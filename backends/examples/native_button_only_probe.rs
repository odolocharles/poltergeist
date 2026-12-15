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
            eprintln!("Native input initialization failed: {error}");
            return;
        }
    };

    println!("BUTTON-ONLY TEST");
    println!("No cursor movement will be performed.");
    println!("Position your physical cursor over a LibreWolf test button.");

    for remaining in (1..=10).rev() {
        println!("{remaining}...");
        thread::sleep(Duration::from_secs(1));
    }

    println!("Pressing left button...");
    if let Err(error) = input.press(Button::Left) {
        eprintln!("Press failed: {error}");
        return;
    }

    thread::sleep(Duration::from_millis(250));

    println!("Releasing left button...");
    if let Err(error) = input.release(Button::Left) {
        eprintln!("Release failed: {error}");
        return;
    }

    println!("Button-only test completed.");
}
