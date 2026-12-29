//! Helper for the build script: makes a key and signs a new version for the pc.

use anyhow::{Context, Result, bail};
use sidekid_proto::update::{Update, new_key, public_key};
use std::io::Write;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["new-key", file] => {
            let (secret, _) = new_key()?;
            // Never overwrite an existing key: the pc could then no longer be updated.
            let mut new = std::fs::OpenOptions::new();
            new.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut new, 0o600);
            let mut f = new.open(file)?;
            f.write_all(hex::encode(secret).as_bytes())?;
        }
        ["public-key", file] => println!("{}", public_key(&read(file)?)),
        ["sign", file, build, exe, out] => {
            let update = Update::sign(build.parse()?, std::fs::read(exe)?, &read(file)?);
            std::fs::write(out, update.to_bytes()?)?;
        }
        _ => bail!("sidekid-sign new-key <file> | public-key <file> | sign <file> <build> <exe> <out>"),
    }
    Ok(())
}

fn read(file: &str) -> Result<[u8; 32]> {
    let text = std::fs::read_to_string(file).with_context(|| format!("cannot read {file}"))?;
    hex::decode(text.trim())?.try_into().ok().context("the key is not valid")
}
