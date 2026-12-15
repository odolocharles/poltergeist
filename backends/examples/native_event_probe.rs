use poltergeist_backends::NativeInput;
use poltergeist_core::{Button, InputBackend};
use std::{thread, time::Duration};

fn main() {
    if std::env::var("POLTERGEIST_CONFIRM_REAL_INPUT").as_deref() != Ok("YES") {
        println!("Set POLTERGEIST_CONFIRM_REAL_INPUT=YES to continue.");
        return;
    }

    let mut input = match NativeInput::new() {
        Ok(device) => device,
        Err(error) => {
            eprintln!("Could not initialize native input: {error}");
            return;
        }
    };

    println!("Virtual device created. Find its event node now.");
    println!("Events will be sent in 15 seconds.");

    for remaining in (1..=15).rev() {
        println!("{remaining}...");
        thread::sleep(Duration::from_secs(1));
    }

    println!("Sending left-button press...");
    if let Err(error) = input.press(Button::Left) {
        eprintln!("Button press failed: {error}");
        return;
    }

    thread::sleep(Duration::from_millis(300));

    println!("Sending left-button release...");
    if let Err(error) = input.release(Button::Left) {
        eprintln!("Button release failed: {error}");
        return;
    }

    thread::sleep(Duration::from_secs(1));

    println!("Sending scroll down...");
    if let Err(error) = input.scroll(0, -5) {
        eprintln!("Scroll down failed: {error}");
        return;
    }

    thread::sleep(Duration::from_secs(1));

    println!("Sending scroll up...");
    if let Err(error) = input.scroll(0, 5) {
        eprintln!("Scroll up failed: {error}");
        return;
    }

    println!("Event probe completed.");
    thread::sleep(Duration::from_secs(3));
}
