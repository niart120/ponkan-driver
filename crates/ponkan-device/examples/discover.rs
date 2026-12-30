use ponkan_device::{Error, discover};

fn main() -> Result<(), Error> {
    let candidates = discover()?;
    println!("{} candidate(s)", candidates.len());
    for candidate in candidates {
        match candidate.serial() {
            Some(serial) => println!("{} {serial:?}", candidate.product()),
            None => println!("{} (no serial)", candidate.product()),
        }
    }
    Ok(())
}
