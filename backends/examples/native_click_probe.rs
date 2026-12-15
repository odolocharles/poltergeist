use poltergeist_backends::NativeInput;
use poltergeist_core::{Button, InputBackend};
use std::{thread, time::Duration};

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

    println!("Keep your blank text editor visible.");
    println!("One real click will occur in five seconds.");

    for remaining in (1..=5).rev() {
        println!("{remaining}...");
        thread::sleep(Duration::from_secs(1));
    }

    println!("Moving cursor to screen center...");
    if let Err(error) = input.move_to(0.50, 0.50) {
        eprintln!("Cursor movement failed: {error}");
        return;
    }

    thread::sleep(Duration::from_millis(500));

    println!("Pressing left mouse button...");
    if let Err(error) = input.press(Button::Left) {
        eprintln!("Mouse press failed: {error}");
        return;
    }

    thread::sleep(Duration::from_millis(150));

    println!("Releasing left mouse button...");
    if let Err(error) = input.release(Button::Left) {
        eprintln!("Mouse release failed: {error}");
        let _ = input.release(Button::Left);
        return;
    }

    println!("Click test completed.");
}
