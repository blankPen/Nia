//! Stable local code signing for the macOS app bundle.
//!
//! macOS keys TCC grants (Screen Recording, Accessibility, Microphone) on an
//! app's designated requirement. The release packages are ad-hoc signed, so
//! their requirement is the binary's cdhash: every release looks like a new
//! app and asks for the permissions again. A certificate-backed requirement
//! names the certificate instead, so a re-sign with the same identity keeps
//! the grants across updates.
//!
//! There is no free Apple-issued certificate to do this with, so the app
//! makes its own, per user, the first time it runs: `Nia Local Signing` in a
//! keychain of its own under `~/.nia-signing/` (the same name and folder as
//! `scripts/macos-local-signing.sh`, whose identity in the login keychain is
//! reused when present). Every staged update is re-signed with it before it
//! replaces the installed app.
//!
//! The private key never leaves this Mac, so it cannot be shared in a release
//! (that would let anyone sign code that inherits Nia's grants). It also means
//! another local process running as this user could sign with it too — the
//! cost of not paying for a Developer ID certificate.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context as _, bail};

/// The identity name, and the certificate's common name.
pub const IDENTITY_NAME: &str = "Nia Local Signing";
/// Keychain the identity is generated into when the login keychain has none.
const KEYCHAIN_FILE: &str = "nia-signing.keychain-db";
const KEYCHAIN_PASS: &str = "nia-local";
/// Entitlements the release bundle is signed with
/// (`dist/macos/Nia.entitlements`, kept here because a downloaded bundle
/// doesn't carry the file).
const ENTITLEMENTS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>com.apple.security.device.audio-input</key>
	<true/>
	<key>com.apple.security.files.user-selected.read-write</key>
	<true/>
	<key>com.apple.security.files.downloads.read-write</key>
	<true/>
</dict>
</plist>
"#;

/// Where a signing identity was found.
#[derive(Debug, Clone)]
pub struct LocalSigning {
    pub identity: String,
    /// The dedicated keychain, when the identity lives there; `None` for the
    /// login keychain's (the search list finds it).
    keychain: Option<PathBuf>,
}

fn security() -> Command {
    Command::new("/usr/bin/security")
}

fn trusted_output(command: &mut Command, what: &str) -> anyhow::Result<String> {
    let output = command
        .output()
        .with_context(|| format!("running {what}"))?;
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if !output.status.success() {
        bail!("{what} failed ({}): {}", output.status, combined.trim());
    }
    Ok(combined)
}

fn signing_dir() -> anyhow::Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| !home.as_os_str().is_empty())
        .context("HOME is not set")?;
    Ok(home.join(".nia-signing"))
}

fn dedicated_keychain() -> anyhow::Result<PathBuf> {
    Ok(signing_dir()?.join(KEYCHAIN_FILE))
}

/// Whether `find-identity` output lists [`IDENTITY_NAME`].
fn lists_identity(output: &str) -> bool {
    output
        .lines()
        .any(|line| line.contains(&format!("\"{IDENTITY_NAME}\"")))
}

fn login_keychain_has_identity() -> bool {
    security()
        .args(["find-identity", "-v", "-p", "codesigning"])
        .output()
        .map(|output| {
            output.status.success()
                && lists_identity(&String::from_utf8_lossy(&output.stdout))
        })
        .unwrap_or(false)
}

fn keychain_has_identity(keychain: &Path) -> bool {
    // Not `-v`: a self-signed certificate without trust settings still signs
    // when named explicitly with `--keychain`, it just isn't reported valid.
    security()
        .args(["find-identity", "-p", "codesigning"])
        .arg(keychain)
        .output()
        .map(|output| {
            output.status.success()
                && lists_identity(&String::from_utf8_lossy(&output.stdout))
        })
        .unwrap_or(false)
}

fn unlock_keychain(keychain: &Path) -> anyhow::Result<()> {
    trusted_output(
        security()
            .args(["unlock-keychain", "-p", KEYCHAIN_PASS])
            .arg(keychain),
        "unlocking the Nia signing keychain",
    )?;
    Ok(())
}

/// The identity to sign with: the login keychain's if it has one (made by
/// `scripts/macos-local-signing.sh`), else the dedicated keychain's, creating
/// it on first use.
pub fn ensure_local_signing() -> anyhow::Result<LocalSigning> {
    if login_keychain_has_identity() {
        return Ok(LocalSigning {
            identity: IDENTITY_NAME.to_owned(),
            keychain: None,
        });
    }
    let keychain = dedicated_keychain()?;
    if keychain.exists() && keychain_has_identity(&keychain) {
        unlock_keychain(&keychain)?;
        return Ok(LocalSigning {
            identity: IDENTITY_NAME.to_owned(),
            keychain: Some(keychain),
        });
    }
    create_identity(&keychain)?;
    Ok(LocalSigning {
        identity: IDENTITY_NAME.to_owned(),
        keychain: Some(keychain),
    })
}

fn create_identity(keychain: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = signing_dir()?;
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).ok();

    let key = dir.join("nia-local.key");
    let cert = dir.join("nia-local.crt");
    let p12 = dir.join("nia-local.p12");
    if !key.exists() || !cert.exists() {
        let output = Command::new("/usr/bin/openssl")
            .args([
                "req",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-keyout",
            ])
            .arg(&key)
            .arg("-out")
            .arg(&cert)
            .args([
                "-days",
                "3650",
                "-subj",
                &format!("/CN={IDENTITY_NAME}/"),
                "-addext",
                "basicConstraints=critical,CA:TRUE",
                "-addext",
                "keyUsage=critical,digitalSignature,keyEncipherment,keyCertSign",
                "-addext",
                "extendedKeyUsage=codeSigning",
            ])
            .output()
            .context("running openssl to make the local signing certificate")?;
        if !output.status.success() {
            bail!(
                "openssl couldn't create the local signing certificate: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).ok();
    }
    // PKCS#12 with the old ciphers the keychain accepts.
    let output = Command::new("/usr/bin/openssl")
        .args(["pkcs12", "-export", "-inkey"])
        .arg(&key)
        .arg("-in")
        .arg(&cert)
        .arg("-out")
        .arg(&p12)
        .args(["-passout", &format!("pass:{KEYCHAIN_PASS}")])
        .args([
            "-keypbe",
            "PBE-SHA1-3DES",
            "-certpbe",
            "PBE-SHA1-3DES",
            "-macalg",
            "sha1",
        ])
        .output()
        .context("running openssl to package the local signing identity")?;
    if !output.status.success() {
        bail!(
            "openssl couldn't package the local signing identity: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    std::fs::set_permissions(&p12, std::fs::Permissions::from_mode(0o600)).ok();

    if !keychain.exists() {
        trusted_output(
            security()
                .args(["create-keychain", "-p", KEYCHAIN_PASS])
                .arg(keychain),
            "creating the Nia signing keychain",
        )?;
    }
    unlock_keychain(keychain)?;
    // No auto-lock: the updater signs while the app runs, without the person.
    trusted_output(
        security().arg("set-keychain-settings").arg(keychain),
        "configuring the Nia signing keychain",
    )?;
    trusted_output(
        security()
            .args(["import"])
            .arg(&p12)
            .arg("-k")
            .arg(keychain)
            .args(["-P", KEYCHAIN_PASS, "-T", "/usr/bin/codesign"]),
        "importing the Nia signing identity",
    )?;
    trusted_output(
        security()
            .args([
                "set-key-partition-list",
                "-S",
                "apple-tool:,apple:,codesign:",
                "-s",
                "-k",
                KEYCHAIN_PASS,
            ])
            .arg(keychain),
        "allowing codesign to use the Nia signing identity",
    )?;
    if !keychain_has_identity(keychain) {
        bail!("the local signing identity didn't take");
    }
    Ok(())
}

/// The designated requirement `codesign -d -r-` reports for a bundle.
fn designated_requirement(bundle: &Path) -> Option<String> {
    let output = Command::new("/usr/bin/codesign")
        .args(["-d", "-r-"])
        .arg(bundle)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    // codesign prints this one on stderr.
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Some(text)
}

/// Whether a designated requirement is keyed on a certificate (stable across
/// rebuilds) rather than a cdhash (ad-hoc, changes every release).
fn requirement_is_stable(requirement: &str) -> bool {
    requirement.contains("certificate leaf")
}

/// Whether the bundle already has a certificate-backed requirement.
pub fn bundle_has_stable_requirement(bundle: &Path) -> bool {
    designated_requirement(bundle).is_some_and(|text| requirement_is_stable(&text))
}

/// Strip the download quarantine flag so the re-signed app opens without
/// Gatekeeper's first-run block.
fn strip_quarantine(bundle: &Path) {
    let _ = Command::new("/usr/bin/xattr")
        .args(["-dr", "com.apple.quarantine"])
        .arg(bundle)
        .output();
}

fn entitlements_file() -> anyhow::Result<(PathBuf, TempFile)> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "nia-entitlements-{}-{}.plist",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&path, ENTITLEMENTS)
        .with_context(|| format!("writing {}", path.display()))?;
    Ok((path.clone(), TempFile(path)))
}

struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn sign_target(
    target: &Path,
    signing: &LocalSigning,
    entitlements: &Path,
    identifier: Option<&str>,
) -> anyhow::Result<()> {
    let mut command = Command::new("/usr/bin/codesign");
    command
        .args(["--force", "--options", "runtime", "--entitlements"])
        .arg(entitlements)
        .arg("--sign")
        .arg(&signing.identity);
    if let Some(keychain) = &signing.keychain {
        unlock_keychain(keychain)?;
        command.arg("--keychain").arg(keychain);
    }
    if let Some(identifier) = identifier {
        command.args(["--identifier", identifier]);
    }
    command.arg(target);
    let output = command
        .output()
        .with_context(|| format!("running codesign on {}", target.display()))?;
    if !output.status.success() {
        bail!(
            "codesign failed on {} ({}): {}",
            target.display(),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// Sign a macOS app bundle inside-out with the local identity: the engine
/// helper with its own identifier, then the bundle that seals it. Verifies
/// the result; leaves the bundle unusable on failure, so callers sign a fresh
/// copy.
pub fn sign_mac_bundle(bundle: &Path, signing: &LocalSigning) -> anyhow::Result<()> {
    strip_quarantine(bundle);
    let (entitlements, _guard) = entitlements_file()?;
    let engine = bundle.join("Contents/MacOS/Nia Engine");
    if engine.is_file() {
        sign_target(&engine, signing, &entitlements, Some("sh.nia.app.engine"))
            .context("signing Nia Engine")?;
    }
    sign_target(bundle, signing, &entitlements, None).context("signing Nia.app")?;
    let verify = Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict", "--verbose=2"])
        .arg(bundle)
        .output()
        .context("running codesign --verify")?;
    if !verify.status.success() {
        bail!(
            "the signed app didn't verify ({}): {}",
            verify.status,
            String::from_utf8_lossy(&verify.stderr).trim()
        );
    }
    if !bundle_has_stable_requirement(bundle) {
        bail!("the signed app still has an ad-hoc designated requirement");
    }
    Ok(())
}

/// Make sure a staged app bundle carries the local identity's stable
/// requirement. Leaves a bundle that already has a certificate-backed
/// requirement (e.g. a future Developer ID-signed release) alone.
pub fn ensure_mac_bundle_signed(bundle: &Path) -> anyhow::Result<()> {
    if bundle_has_stable_requirement(bundle) {
        return Ok(());
    }
    let signing = ensure_local_signing()?;
    sign_mac_bundle(bundle, &signing)
}

/// One-time migration of the installed bundle: if it is ad-hoc signed, copy
/// it beside itself, sign the copy with the local identity, swap it into
/// place and prune the old copy. Returns whether the bundle was replaced (and
/// the app should relaunch).
pub fn migrate_bundle_to_local_signing(bundle: &Path) -> anyhow::Result<bool> {
    if bundle_has_stable_requirement(bundle) {
        return Ok(false);
    }
    // Gatekeeper's read-only randomized copy can't be replaced here; the app
    // has to be moved to Applications first, as its updater already says.
    if bundle
        .components()
        .any(|part| part.as_os_str() == "AppTranslocation")
    {
        return Ok(false);
    }
    let parent = bundle
        .parent()
        .context("app bundle has no parent directory")?;
    let name = bundle
        .file_name()
        .context("app bundle has no name")?
        .to_string_lossy();
    let fresh = parent.join(format!(".{name}.signed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&fresh);
    let staged = run_ditto(bundle, &fresh).and_then(|()| {
        let signing = ensure_local_signing()?;
        sign_mac_bundle(&fresh, &signing)
    });
    if let Err(err) = staged {
        let _ = std::fs::remove_dir_all(&fresh);
        return Err(err);
    }
    if let Err(err) = crate::swap_mac_bundles(&fresh, bundle) {
        let _ = std::fs::remove_dir_all(&fresh);
        return Err(err);
    }
    crate::prune_retired_mac_bundles(bundle);
    Ok(true)
}

fn run_ditto(from: &Path, to: &Path) -> anyhow::Result<()> {
    let output = Command::new("/usr/bin/ditto")
        .arg(from)
        .arg(to)
        .output()
        .context("running ditto")?;
    if !output.status.success() {
        bail!(
            "ditto failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adhoc_requirement_is_cdhash_not_stable() {
        let adhoc = "Executable=/Applications/Nia.app/Contents/MacOS/nia\n\
                     designated => cdhash H\"112437dd98067979c718360d2b1edb9442caddd2\"\n";
        assert!(!requirement_is_stable(adhoc));
    }

    #[test]
    fn certificate_requirement_is_stable() {
        let local = "Executable=/Applications/Nia.app/Contents/MacOS/nia\n\
                     designated => identifier \"sh.nia.app\" and certificate leaf = H\"c8430e\"\n";
        let developer_id = "Executable=/Applications/Nia.app/Contents/MacOS/nia\n\
                     designated => identifier \"sh.nia.app\" and anchor apple generic and \
                     certificate leaf[subject.OU] = \"TEAMID\"\n";
        assert!(requirement_is_stable(local));
        assert!(requirement_is_stable(developer_id));
    }

    #[test]
    fn lists_identity_reads_find_identity_output() {
        let found = "  1) C8430E1C \"Nia Local Signing\"\n     1 valid identities found\n";
        let missing = "     0 valid identities found\n";
        assert!(lists_identity(found));
        assert!(!lists_identity(missing));
    }
}