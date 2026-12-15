use poltergeist_backends::NativeInput;
use std::{thread, time::Duration};

fn main() {
    if std::env::var("POLTERGEIST_CONFIRM_REAL_INPUT").as_deref() != Ok("YES") {
        println!("Set POLTERGEIST_CONFIRM_REAL_INPUT=YES to continue.");
        return;
    }

    println!("Creating the Poltergeist native input device...");

    let _device = match NativeInput::new() {
        Ok(device) => device,
        Err(error) => {
            eprintln!("Native input initialization failed: {error}");
            return;
        }
    };

    println!("Device is active for 60 seconds.");
    println!("Inspect it from another terminal now.");
    thread::sleep(Duration::from_secs(60));
    println!("Inspection finished.");
}
