use poltergeist_backends::NativeInput;
use poltergeist_core::{InputBackend, Key};
use std::{thread, time::Duration};

fn main() {
    if std::env::var("POLTERGEIST_CONFIRM_REAL_INPUT")
        .ok()
        .as_deref()
        != Some("YES")
    {
        println!("Real input disabled. Set POLTERGEIST_CONFIRM_REAL_INPUT=YES to authorize.");
        return;
    }

    println!("Initializing native keyboard test...");

    let mut input = match NativeInput::new() {
        Ok(input) => input,
        Err(error) => {
            eprintln!("Initialization failed: {error}");
            return;
        }
    };

    println!("Focus a blank text editor now. Do not focus the terminal.");
    println!("Sending one A key press in five seconds.");

    for remaining in (1..=5).rev() {
        println!("{remaining}...");
        thread::sleep(Duration::from_secs(1));
    }

    println!("Pressing A...");
    if let Err(error) = input.key_down(Key::A) {
        eprintln!("Key down failed: {error}");
        return;
    }

    thread::sleep(Duration::from_millis(500));

    println!("Releasing A...");
    if let Err(error) = input.key_up(Key::A) {
        eprintln!("Key up failed: {error}");
        return;
    }

    println!("Single-key test completed.");
}
