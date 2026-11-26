//! Upload a local file to a libfw server using the resumable transfer engine.
//!
//! Usage: `cargo run -p file-transfer --example send_file -- <server_url> [local_file] [remote_path]`
//! Defaults: http://127.0.0.1:8080, ./test-upload.bin, /uploads/test-upload.bin

use std::path::PathBuf;

use file_transfer::send_file;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let server = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "http://127.0.0.1:8080".to_string());
    let local = std::env::args()
        .nth(2)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("test-upload.bin"));
    let remote = std::env::args()
        .nth(3)
        .unwrap_or_else(|| "/uploads/test-upload.bin".to_string());

    // Create a small test file if none was provided.
    if !local.exists() {
        let data: Vec<u8> = (0..1024u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&local, &data)?;
        println!("created test file {} ({} bytes)", local.display(), data.len());
    }

    println!("uploading {} -> {}:{}", local.display(), server, remote);
    let bytes = send_file(&server, &local, &remote).await?;
    println!("done: {bytes} bytes transferred");
    Ok(())
}
