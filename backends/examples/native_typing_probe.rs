use poltergeist_backends::NativeInput;
use poltergeist_core::{InputBackend, Key};
use std::{thread, time::Duration};

fn type_key(input: &mut NativeInput, key: Key) -> Result<(), String> {
    input
        .key_down(key)
        .map_err(|e| format!("Key down failed: {e}"))?;

    thread::sleep(Duration::from_millis(80));

    if let Err(error) = input.key_up(key) {
        let _ = input.key_up(key);
        return Err(format!("Key release failed: {error}"));
    }

    thread::sleep(Duration::from_millis(120));
    Ok(())
}

fn main() {
    if std::env::var("POLTERGEIST_CONFIRM_REAL_INPUT")
        .ok()
        .as_deref()
        != Some("YES")
    {
        println!("Real input disabled.");
        return;
    }

    let mut input = match NativeInput::new() {
        Ok(input) => input,
        Err(error) => {
            eprintln!("Initialization failed: {error}");
            return;
        }
    };

    let phrase = [
        Key::P,
        Key::O,
        Key::L,
        Key::T,
        Key::E,
        Key::R,
        Key::G,
        Key::E,
        Key::I,
        Key::S,
        Key::T,
        Key::Space,
        Key::T,
        Key::E,
        Key::S,
        Key::T,
    ];

    println!("Focus your blank text editor now.");
    println!("Typing begins in five seconds. No clicks or Enter.");

    for remaining in (1..=5).rev() {
        println!("{remaining}...");
        thread::sleep(Duration::from_secs(1));
    }

    for key in phrase {
        if let Err(error) = type_key(&mut input, key) {
            eprintln!("{error}");
            return;
        }
    }

    println!("Typing test completed.");
}
