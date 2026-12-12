//! Encore's phone setup, run from a terminal instead of a TV: the same QR
//! code, the same relay, a real Spotify sign-in. Handy to try the phone
//! page without Matte, as a TV that has no Spotify app yet sees it.
//!
//!   cargo run --example pair                  a new TV: the phone walks you
//!                                             through making your app
//!   cargo run --example pair -- --client-id ID   a TV that has one
//!   cargo run --example pair -- --key         ask for a Soloist key too
//!
//! A key is only counted, never shown or kept.

use std::sync::mpsc;
use tvos_encore::oauth;
use tvos_encore::pair::{self, Pairing, Steps};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut client_id = args.windows(2).find(|w| w[0] == "--client-id").map(|w| w[1].clone()).unwrap_or_default();
    let steps = Steps { key: args.iter().any(|a| a == "--key"), account: true };
    let (tx, rx) = mpsc::channel();
    let pairing = Pairing::start("this computer", steps, &client_id, move |m| {
        let _ = tx.send(m);
    })
    .expect("the pairing relay");
    print_qr(pairing.url());
    println!("Scan it with your phone (any network). {}", if client_id.is_empty() { "No app yet: the page shows how to make one." } else { "" });
    for m in rx {
        if let Some(key) = m.key {
            println!("✓ a Soloist key arrived ({} characters, not shown)", key.len());
        }
        if let Some(id) = m.client_id.filter(|c| !c.is_empty()) {
            println!("✓ your app's client ID arrived: {id}");
            client_id = id;
        }
        if let Some(code) = m.code {
            let id = client_id.clone();
            println!("✓ a sign-in code arrived");
            match oauth::exchange(&id, pairing.verifier(), &code) {
                Ok(session) => {
                    println!("✓ signed in as {}", who(&session.access_token));
                    return;
                }
                Err(err) => println!("✗ Spotify refused the code: {err}"),
            }
        }
    }
}

fn who(token: &str) -> String {
    let me = ureq::get("https://api.spotify.com/v1/me").set("Authorization", &format!("Bearer {token}")).call();
    match me.map_err(|e| e.to_string()).and_then(|r| r.into_string().map_err(|e| e.to_string())) {
        Ok(body) => {
            let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
            v["display_name"].as_str().or(v["id"].as_str()).unwrap_or("someone").to_string()
        }
        Err(err) => format!("someone (/me: {err})"),
    }
}

/// The code in the terminal, two modules a character, with its quiet zone.
fn print_qr(text: &str) {
    let Some((n, m)) = pair::qr(text) else { return };
    let dark = |x: i32, y: i32| x >= 0 && y >= 0 && (x as usize) < n && (y as usize) < n && m[y as usize * n + x as usize];
    let color = |d: bool| if d { 16 } else { 231 };
    for y in (-2..n as i32 + 2).step_by(2) {
        let line: String = (-2..n as i32 + 2).map(|x| format!("\x1b[38;5;{}m\x1b[48;5;{}m▀", color(dark(x, y)), color(dark(x, y + 1)))).collect();
        println!("{line}\x1b[0m");
    }
}
