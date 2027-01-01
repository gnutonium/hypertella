//! Only associate hypertella: with this executable. Leave magnets and URNs alone.
use anyhow::Result;

#[cfg(target_os = "linux")]
pub fn register() -> Result<()> {
    use anyhow::{Context, ensure};
    use std::{env, fs, io::Write, process::Command};

    // Keep the user's normal menu launcher intact. Only this entry takes a URL.
    const HANDLER: &str = "hypertella-links.desktop";
    let dir = super::data_home()?.join("applications");
    fs::create_dir_all(&dir)?;
    let exe = env::current_exe()?;
    let exe = exe.to_str().context("Executable path must be UTF-8")?;
    ensure!(
        !exe.chars().any(char::is_control),
        "Invalid executable path"
    );
    // Desktop entries unescape string values before parsing Exec's quoted arguments.
    let mut escaped = String::new();
    for ch in exe.chars() {
        match ch {
            '%' => escaped.push('%'),
            '\\' => escaped.push_str(r"\\\"),
            '"' | '`' | '$' => escaped.push_str(r"\\"),
            _ => {}
        }
        escaped.push(ch);
    }
    let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
    writeln!(
        tmp,
        "[Desktop Entry]\nType=Application\nName=Hypertella\nIcon=hypertella\nNoDisplay=true\nTerminal=false\nExec=\"{escaped}\" --open %u\nMimeType=x-scheme-handler/hypertella;"
    )?;
    tmp.persist(dir.join(HANDLER))?;
    let _ = Command::new("update-desktop-database").arg(&dir).status();
    let status = Command::new("xdg-mime")
        .args(["default", HANDLER, "x-scheme-handler/hypertella"])
        .status()
        .context("Could not run xdg-mime. Install xdg-utils.")?;
    ensure!(status.success(), "xdg-mime failed with {status}");
    println!("Registered hypertella:// in {}", dir.display());
    Ok(())
}

#[cfg(windows)]
pub fn register() -> Result<()> {
    use anyhow::{Context, ensure};
    use std::{env, process::Command};
    let exe = env::current_exe()?;
    let exe = exe.to_str().context("Invalid executable path")?;
    let root = r"HKCU\Software\Classes\hypertella";
    let set = |path: &str, name: Option<&str>, data: &str| -> Result<()> {
        let mut cmd = Command::new("reg.exe");
        cmd.args(["add", path]);
        if let Some(name) = name {
            cmd.args(["/v", name]);
        } else {
            cmd.arg("/ve");
        }
        let status = cmd.args(["/t", "REG_SZ", "/d", data, "/f"]).status()?;
        ensure!(status.success(), "Could not register {path}");
        Ok(())
    };
    set(root, None, "URL:Hypertella Protocol")?;
    set(root, Some("URL Protocol"), "")?;
    set(
        &format!(r"{root}\shell\open\command"),
        None,
        &format!(r#""{exe}" --open "%1""#),
    )?;
    println!("Registered hypertella:// for this user");
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn register() -> Result<()> {
    let exe = std::env::current_exe()?;
    let app = exe
        .ancestors()
        .nth(3)
        .filter(|p| p.extension().is_some_and(|e| e == "app"));
    let Some(app) = app else {
        anyhow::bail!("Move Hypertella.app into Applications and open it once to register links");
    };
    let status = std::process::Command::new("/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister")
        .arg("-f").arg(app).status()?;
    anyhow::ensure!(status.success(), "Launch Services registration failed");
    println!("Registered {}", app.display());
    Ok(())
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub fn register() -> Result<()> {
    anyhow::bail!("No link registration available on this platform")
}
