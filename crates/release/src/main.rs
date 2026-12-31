use clap::Parser;
use machinecove_engine::update::{APPIMAGE_MANIFEST, MANIFEST, manifest_for, signature_of};
use minisign::{KeyAlgorithm, KeyPair, SecretKeyBox};
use std::error::Error;
use std::fs::{self, OpenOptions};
use std::io::{Cursor, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

/// For the maintainer: makes the signing key, and prepares the files of a release.
#[derive(Parser)]
enum Cli {
    /// Make a new signing key. Programs already out there only accept updates signed with the old one.
    NewKey {
        /// Where to keep the secret key. Never commit it or share it
        secret: PathBuf,
        /// Where to write the public key
        #[arg(default_value = "release.pub")]
        public: PathBuf,
    },
    /// Sign a program built from this version, and the AppImage made of it
    Pack {
        #[arg(long)]
        secret: PathBuf,
        program: PathBuf,
        appimage: PathBuf,
        #[arg(default_value = "target/dist")]
        out: PathBuf,
    },
}

fn main() -> Result<(), Box<dyn Error>> {
    match Cli::parse() {
        Cli::NewKey { secret, public } => {
            let keys = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519)?;
            if let Some(folder) = secret.parent() {
                fs::create_dir_all(folder)?;
            }
            // Fails if there is a key already: losing one would strand every installed copy.
            let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&secret)?;
            file.write_all(keys.sk.to_box(None)?.to_string().as_bytes())?;
            fs::write(&public, keys.pk.to_box()?.to_string())?;
            println!("Secret key: {}  (keep a copy somewhere safe)", secret.display());
            println!("Public key: {}", public.display());
        }
        Cli::Pack { secret, program, appimage, out } => {
            let version = env!("CARGO_PKG_VERSION");
            let key = SecretKeyBox::from_string(&fs::read_to_string(secret)?)?.into_unencrypted_secret_key()?;
            // Compilers put file paths into programs, and those would publish the maintainer's user name. The
            // AppImage is packed, so only the program itself can be searched.
            let home = std::env::var("HOME").unwrap_or_default();
            let bytes = fs::read(&program)?;
            if home.len() > 1 && bytes.windows(home.len()).any(|w| w == home.as_bytes()) {
                return Err(format!("the program contains {home}; build it with ./release.sh").into());
            }
            fs::create_dir_all(&out)?;
            for (manifest, file, bytes) in [
                (MANIFEST, format!("machinecove-{version}-x86_64"), bytes),
                (APPIMAGE_MANIFEST, format!("MachineCove-{version}-x86_64.AppImage"), fs::read(appimage)?),
            ] {
                let text = manifest_for(version, &file, &bytes);
                let signature = minisign::sign(None, &key, Cursor::new(&text), None, None)?;
                fs::write(out.join(&file), &bytes)?;
                fs::write(out.join(manifest), &text)?;
                fs::write(out.join(signature_of(manifest)), signature.to_string())?;
                println!("{} is ready in {}", file, out.display());
            }
        }
    }
    Ok(())
}
