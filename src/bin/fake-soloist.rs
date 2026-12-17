//! A made-up Soloist, for Encore's tests only (never packaged): it takes
//! the same arguments, keeps the key `setup-api-key` reads, serves the
//! WebSocket API with two made-up tracks, and plays a short tone through
//! whatever `libpulse.so.0` it finds, as Soloist does.

use serde_json::{json, Value};
use std::ffi::{c_char, c_int, c_void};
use std::io::Read;
use std::net::TcpListener;
use std::path::PathBuf;
use tungstenite::Message;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |names: &[&str]| args.iter().position(|a| names.contains(&a.as_str())).and_then(|i| args.get(i + 1)).cloned();
    if args.first().map(String::as_str) == Some("--version") {
        println!("soloist 9.9.9 build 1 (20261207) (gfake) (linux/x86_64)");
        return;
    }
    let data = PathBuf::from(arg(&["-D", "--data-dir"]).unwrap_or_else(|| ".".into()));
    std::fs::create_dir_all(&data).unwrap();
    if args.first().map(String::as_str) == Some("setup-api-key") {
        let mut key = String::new();
        std::io::stdin().read_to_string(&mut key).unwrap();
        std::fs::write(data.join("api-key-stored"), key.trim()).unwrap();
        return;
    }
    // What it was started with, for the tests to look at.
    std::fs::write(data.join("args"), args.join("\n")).unwrap();
    if !data.join("api-key-stored").exists() {
        eprintln!("Error: API key setup is incomplete. Run soloist setup-api-key with the same --data-dir, or supply --api-key.");
        std::process::exit(1);
    }
    let name = arg(&["-n", "--device-name"]).unwrap_or_default();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    std::fs::write(data.join("ws.port"), listener.local_addr().unwrap().port().to_string()).unwrap();
    println!("fake soloist {name} up");
    if std::env::var_os("ENCORE_PULSE_SOCKET").is_some() {
        std::thread::spawn(tone);
    }
    for conn in listener.incoming() {
        let Ok(conn) = conn else { continue };
        let name = name.clone();
        std::thread::spawn(move || serve(conn, &name));
    }
}

fn track(n: u32) -> Value {
    let (title, artist) = if n == 0 { ("Night Drive", "Ana") } else { ("Morning Light", "Leo") };
    json!({"uri": format!("spotify:track:{n}"), "entity_type": "track", "decorations": {
        "identity": {"name": title},
        "creators": [{"uri": "spotify:artist:x", "entity_type": "artist", "decorations": {"identity": {"name": artist}}}],
        "playback": {"duration_ms": 200000}}})
}

fn serve(conn: std::net::TcpStream, name: &str) {
    let Ok(mut ws) = tungstenite::accept(conn) else { return };
    let mut status = "playing";
    let mut n = 0;
    let state = |status: &str, n: u32| {
        json!({"type": "playback_state", "status": status, "item": track(n), "context": null,
               "position": {"position_ms": 1000, "timestamp_ms": 0, "speed": 1.0}, "volume": 50, "is_active": true,
               "options": {"shuffle": false, "repeat": "off", "playback_speed": 1.0, "modes": {}}, "available_actions": {}})
    };
    let send = |ws: &mut tungstenite::WebSocket<_>, v: Value| ws.send(Message::text(v.to_string())).is_ok();
    send(&mut ws, json!({"type": "auth_state", "logged_in": true, "is_active": true, "device_name": name}));
    send(&mut ws, state(status, n));
    while let Ok(m) = ws.read() {
        let Message::Text(t) = m else { continue };
        let Ok(v) = serde_json::from_str::<Value>(t.as_str()) else {
            send(&mut ws, json!({"type": "error", "message": "malformed JSON"}));
            continue;
        };
        let command = v["command"].as_str().unwrap_or_default().to_string();
        let reply = match command.as_str() {
            "get_state" => Some(state(status, n)),
            "get_queue" => Some(json!({"type": "queue_changed", "previous": [], "upcoming": [{"uid": "u1", "source": "context", "item": track(1 - n)}]})),
            "pause" | "play" => {
                status = if command == "pause" { "paused" } else { "playing" };
                Some(json!({"type": "playback_changed", "status": status}))
            }
            "skip_next" | "skip_prev" => {
                n = 1 - n;
                Some(json!({"type": "track_changed", "item": track(n)}))
            }
            "set_volume" => Some(json!({"type": "volume_changed", "volume": v["volume"]})),
            _ => None,
        };
        if command != "get_state" && command != "get_queue" {
            send(&mut ws, json!({"type": "command_result", "command": command}));
        }
        if let Some(r) = reply {
            send(&mut ws, r);
        }
    }
}

/// A second of 440 Hz through libpulse, the way Soloist uses it: loaded at
/// run time, a threaded main loop, a stream written as it has room.
fn tone() {
    unsafe {
        let lib = libc::dlopen(c"libpulse.so.0".as_ptr(), libc::RTLD_NOW);
        if lib.is_null() {
            eprintln!("fake soloist: no libpulse.so.0");
            return;
        }
        macro_rules! f {
            ($name:literal, $ty:ty) => {{
                let p = libc::dlsym(lib, concat!($name, "\0").as_ptr() as *const _);
                assert!(!p.is_null(), $name);
                std::mem::transmute::<*mut c_void, $ty>(p)
            }};
        }
        type Ptr = *mut c_void;
        let ml_new = f!("pa_threaded_mainloop_new", extern "C" fn() -> Ptr);
        let ml_api = f!("pa_threaded_mainloop_get_api", extern "C" fn(Ptr) -> Ptr);
        let ml_start = f!("pa_threaded_mainloop_start", extern "C" fn(Ptr) -> c_int);
        let lock = f!("pa_threaded_mainloop_lock", extern "C" fn(Ptr));
        let unlock = f!("pa_threaded_mainloop_unlock", extern "C" fn(Ptr));
        let ctx_new = f!("pa_context_new", extern "C" fn(Ptr, *const c_char) -> Ptr);
        let ctx_connect = f!("pa_context_connect", extern "C" fn(Ptr, *const c_char, c_int, Ptr) -> c_int);
        let ctx_state = f!("pa_context_get_state", extern "C" fn(Ptr) -> c_int);
        let st_new = f!("pa_stream_new", extern "C" fn(Ptr, *const c_char, *const [u32; 3], Ptr) -> Ptr);
        let st_connect = f!("pa_stream_connect_playback", extern "C" fn(Ptr, *const c_char, Ptr, c_int, Ptr, Ptr) -> c_int);
        let st_state = f!("pa_stream_get_state", extern "C" fn(Ptr) -> c_int);
        let writable = f!("pa_stream_writable_size", extern "C" fn(Ptr) -> usize);
        let write = f!("pa_stream_write", extern "C" fn(Ptr, *const c_void, usize, Ptr, i64, c_int) -> c_int);
        let disconnect = f!("pa_stream_disconnect", extern "C" fn(Ptr) -> c_int);

        let null = std::ptr::null_mut();
        let ml = ml_new();
        let ctx = ctx_new(ml_api(ml), c"fake".as_ptr());
        ml_start(ml);
        let wait = |what: &dyn Fn() -> c_int, ready: c_int| loop {
            lock(ml);
            let s = what();
            unlock(ml);
            if s == ready {
                return true;
            }
            if s == ready + 1 {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        lock(ml);
        ctx_connect(ctx, std::ptr::null(), 0, null);
        unlock(ml);
        if !wait(&|| ctx_state(ctx), 4) {
            eprintln!("fake soloist: no PulseAudio");
            return;
        }
        // pa_sample_spec { FLOAT32LE, 44100, 2 } as three 32-bit words.
        let spec: [u32; 3] = [5, 44_100, 2];
        lock(ml);
        let s = st_new(ctx, c"tone".as_ptr(), &spec, null);
        st_connect(s, std::ptr::null(), null, 0, null, null);
        unlock(ml);
        if !wait(&|| st_state(s), 2) {
            return;
        }
        let mut t = 0u64;
        while t < 44_100 {
            lock(ml);
            let room = writable(s) / 8;
            if room > 0 {
                let frames: Vec<f32> = (t..t + room as u64)
                    .flat_map(|i| {
                        let x = (i as f32 * 440.0 * std::f32::consts::TAU / 44_100.0).sin() * 0.5;
                        [x, x]
                    })
                    .collect();
                write(s, frames.as_ptr() as *const c_void, frames.len() * 4, null, 0, 0);
                t += room as u64;
            }
            unlock(ml);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
        lock(ml);
        disconnect(s);
        unlock(ml);
    }
}
