#[cfg(feature = "gui")]
fn main() -> std::io::Result<()> {
    use epaint_default_fonts::{EMOJI_ICON, HACK_REGULAR, NOTO_EMOJI_REGULAR, UBUNTU_LIGHT};
    use std::{env, fs, path::PathBuf};

    println!("cargo:rerun-if-changed=build.rs");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for (name, font) in [
        ("Hack", HACK_REGULAR),
        ("Ubuntu-Light", UBUNTU_LIGHT),
        ("NotoEmoji-Regular", NOTO_EMOJI_REGULAR),
        ("emoji-icon-font", EMOJI_ICON),
    ] {
        fs::write(
            out.join(name),
            miniz_oxide::deflate::compress_to_vec(font, 9),
        )?;
    }
    Ok(())
}

#[cfg(not(feature = "gui"))]
fn main() {}
