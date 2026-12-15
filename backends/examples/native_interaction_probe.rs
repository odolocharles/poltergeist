use poltergeist_backends::NativeInput;
use poltergeist_core::{Button, InputBackend, Key};
use std::{thread, time::Duration};

fn type_test_line(input: &mut NativeInput) -> Result<(), Box<dyn std::error::Error>> {
    let keys = [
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
        Key::N,
        Key::A,
        Key::T,
        Key::I,
        Key::V,
        Key::E,
        Key::Space,
        Key::I,
        Key::N,
        Key::P,
        Key::U,
        Key::T,
        Key::Space,
        Key::T,
        Key::E,
        Key::S,
        Key::T,
    ];

    for key in keys {
        input.tap_key(key)?;
    }

    input.tap_key(Key::Enter)?;
    Ok(())
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var("POLTERGEIST_CONFIRM_REAL_INPUT")
        .ok()
        .as_deref()
        != Some("YES")
    {
        println!("Real input is disabled.");
        println!("Set POLTERGEIST_CONFIRM_REAL_INPUT=YES to authorize this test.");
        return Ok(());
    }

    println!("Initializing native Linux input...");
    let mut input = NativeInput::new()?;

    println!("Native input initialized.");
    println!("This test will click, type 20 lines, and scroll.");
    println!("Starting in five seconds. Focus your blank text editor now.");

    for remaining in (1..=5).rev() {
        println!("{remaining}...");
        thread::sleep(Duration::from_secs(1));
    }

    println!("Moving the real cursor to screen center...");
    input.move_to(0.50, 0.50)?;
    thread::sleep(Duration::from_millis(500));

    println!("Testing a real left click...");
    input.press(Button::Left)?;
    thread::sleep(Duration::from_millis(120));
    input.release(Button::Left)?;

    thread::sleep(Duration::from_millis(300));

    println!("Testing real keyboard input...");
    for _ in 0..20 {
        type_test_line(&mut input)?;
    }

    thread::sleep(Duration::from_millis(500));

    println!("Testing vertical scrolling down...");
    input.scroll(0, -5)?;
    thread::sleep(Duration::from_millis(700));

    println!("Testing vertical scrolling back up...");
    input.scroll(0, 5)?;
    thread::sleep(Duration::from_millis(500));

    println!("Interaction test completed.");
    println!("The virtual input device will now be released.");
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("Interaction test failed: {error}");
    }
}
