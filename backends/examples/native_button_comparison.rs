use poltergeist_backends::NativeInput;
use poltergeist_core::{Button, InputBackend};
use std::{thread, time::Duration};

fn main() {
    if std::env::var("POLTERGEIST_CONFIRM_REAL_INPUT").as_deref() != Ok("YES") {
        println!("Set POLTERGEIST_CONFIRM_REAL_INPUT=YES to continue.");
        return;
    }

    let mut input = match NativeInput::new() {
        Ok(input) => input,
        Err(error) => {
            eprintln!("Input initialization failed: {error}");
            return;
        }
    };

    println!("Keep the cursor over a blank area of a LibreWolf page.");
    println!("Switch to LibreWolf during the countdown.");

    for remaining in (1..=10).rev() {
        println!("{remaining}...");
        thread::sleep(Duration::from_secs(1));
    }

    println!("Sending LEFT click.");
    if let Err(error) = input.press(Button::Left) {
        eprintln!("Left press failed: {error}");
        return;
    }
    thread::sleep(Duration::from_millis(150));
    if let Err(error) = input.release(Button::Left) {
        eprintln!("Left release failed: {error}");
        return;
    }

    thread::sleep(Duration::from_secs(3));

    println!("Sending RIGHT click.");
    if let Err(error) = input.press(Button::Right) {
        eprintln!("Right press failed: {error}");
        return;
    }
    thread::sleep(Duration::from_millis(150));
    if let Err(error) = input.release(Button::Right) {
        eprintln!("Right release failed: {error}");
        return;
    }

    println!("Comparison completed.");
}
