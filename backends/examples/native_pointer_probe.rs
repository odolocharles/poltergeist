use poltergeist_backends::NativeInput;
use poltergeist_core::InputBackend;
use std::{thread, time::Duration};

fn main() {
    if std::env::var("POLTERGEIST_CONFIRM_REAL_INPUT")
        .ok()
        .as_deref()
        != Some("YES")
    {
        eprintln!("Real input is disabled.");
        eprintln!("Set POLTERGEIST_CONFIRM_REAL_INPUT=YES to authorize the cursor test.");
        return;
    }

    println!("Initializing Poltergeist native Linux input...");

    let mut input = match NativeInput::new() {
        Ok(input) => input,
        Err(error) => {
            eprintln!("Native input initialization failed: {error}");
            return;
        }
    };

    println!("Native input initialized successfully.");
    println!("The real desktop cursor will move. No clicks or typing will occur.");

    for remaining in (1..=5).rev() {
        println!("Starting in {remaining}...");
        thread::sleep(Duration::from_secs(1));
    }

    println!("Moving real cursor to screen center...");
    if let Err(error) = input.move_to(0.50, 0.50) {
        eprintln!("First cursor movement failed: {error}");
        return;
    }

    thread::sleep(Duration::from_secs(1));

    println!("Moving cursor slightly right and down...");
    if let Err(error) = input.move_to(0.52, 0.52) {
        eprintln!("Second cursor movement failed: {error}");
        return;
    }

    println!("Cursor movement events successfully sent to the OS.");
    println!("No clicks, typing, or scrolling were performed.");
    println!("The virtual input device will now be released.");
}
