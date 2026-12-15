use poltergeist_backends::NativeInput;
use poltergeist_core::InputBackend;
use std::{thread, time::Duration};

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

    println!("Move the real cursor over a scrollable LibreWolf page.");
    println!("Do not click or move the cursor during the test.");

    for remaining in (1..=5).rev() {
        println!("Starting in {remaining}...");
        thread::sleep(Duration::from_secs(1));
    }

    println!("TEST 1: One wheel step down.");
    input.scroll(0, -1)?;
    thread::sleep(Duration::from_secs(3));

    println!("TEST 2: Five wheel steps down.");
    input.scroll(0, -5)?;
    thread::sleep(Duration::from_secs(3));

    println!("TEST 3: One wheel step up.");
    input.scroll(0, 1)?;
    thread::sleep(Duration::from_secs(3));

    println!("TEST 4: Five wheel steps up.");
    input.scroll(0, 5)?;
    thread::sleep(Duration::from_secs(3));

    println!("Scroll test completed.");
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("Scroll test failed: {error}");
    }
}
