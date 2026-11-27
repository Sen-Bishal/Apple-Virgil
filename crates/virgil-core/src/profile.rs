//! Provisioning profiles (`.mobileprovision`, `.provisionprofile`).

use std::fs;
use std::path::Path;
use std::time::SystemTime;

use anyhow::{Context, Result, ensure};
use plist::{Dictionary, Value};

#[derive(Debug, Clone)]
pub struct ProvisioningProfile {
    pub name: String,
    pub team_id: String,
    pub entitlements: Dictionary,
    pub expires: Option<SystemTime>,
    pub devices: Vec<String>,
}

impl ProvisioningProfile {
    /// Parses a profile. Profiles are CMS-signed, but the payload is a plain XML plist inside
    /// the file, so it is read directly. Apple's signature on it is not verified.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let start = find(bytes, b"<?xml").context("no plist found inside the provisioning profile")?;
        let end_tag: &[u8] = b"</plist>";
        let end = find(&bytes[start..], end_tag)
            .context("the provisioning profile's plist is cut off")?
            + start
            + end_tag.len();
        let dict = plist::from_bytes::<Value>(&bytes[start..end])
            .context("could not parse the provisioning profile's plist")?
            .into_dictionary()
            .context("the provisioning profile's plist is not a dictionary")?;

        let name = dict
            .get("Name")
            .and_then(Value::as_string)
            .unwrap_or("(unnamed)")
            .to_string();
        let team_id = dict
            .get("TeamIdentifier")
            .and_then(Value::as_array)
            .and_then(|ids| ids.first())
            .and_then(Value::as_string)
            .context("the provisioning profile has no TeamIdentifier")?
            .to_string();
        let entitlements = dict
            .get("Entitlements")
            .and_then(Value::as_dictionary)
            .cloned()
            .context("the provisioning profile has no Entitlements")?;
        let expires = dict
            .get("ExpirationDate")
            .and_then(Value::as_date)
            .map(SystemTime::from);
        let devices = dict
            .get("ProvisionedDevices")
            .and_then(Value::as_array)
            .map(|ids| ids.iter().filter_map(Value::as_string).map(String::from).collect())
            .unwrap_or_default();
        Ok(Self {
            name,
            team_id,
            entitlements,
            expires,
            devices,
        })
    }

    pub fn load(path: &Path) -> Result<Self> {
        let bytes = fs::read(path).with_context(|| format!("could not read {}", path.display()))?;
        Self::parse(&bytes).with_context(|| format!("invalid provisioning profile {}", path.display()))
    }

    /// e.g. `ABCDE12345.com.example.app` or `ABCDE12345.*`
    pub fn application_identifier(&self) -> Option<&str> {
        self.entitlements
            .get("application-identifier")
            .or_else(|| self.entitlements.get("com.apple.application-identifier"))
            .and_then(Value::as_string)
    }

    /// True if the profile's App ID covers `bundle_id`, exactly or through a `*` wildcard.
    pub fn allows_bundle_id(&self, bundle_id: &str) -> bool {
        let Some((_, pattern)) = self.application_identifier().and_then(|id| id.split_once('.'))
        else {
            return false;
        };
        match pattern.strip_suffix('*') {
            Some(prefix) => bundle_id.starts_with(prefix),
            None => pattern == bundle_id,
        }
    }

    /// Fails if the profile can't sign `bundle_id` or has expired.
    pub fn check_usable(&self, bundle_id: &str) -> Result<()> {
        ensure!(
            self.allows_bundle_id(bundle_id),
            "provisioning profile `{}` is for App ID `{}`, which doesn't cover bundle id `{bundle_id}`",
            self.name,
            self.application_identifier().unwrap_or("?")
        );
        if let Some(expires) = self.expires {
            ensure!(
                expires > SystemTime::now(),
                "provisioning profile `{}` has expired; download a new one",
                self.name
            );
        }
        Ok(())
    }

    /// Entitlements to sign with: the profile's own, with wildcard App IDs resolved to `bundle_id`.
    pub fn entitlements_for(&self, bundle_id: &str) -> Dictionary {
        let mut out = self.entitlements.clone();
        for key in ["application-identifier", "com.apple.application-identifier"] {
            if let Some(Value::String(s)) = out.get_mut(key) {
                *s = resolve_wildcard(s, bundle_id);
            }
        }
        if let Some(Value::Array(groups)) = out.get_mut("keychain-access-groups") {
            for group in groups.iter_mut() {
                if let Value::String(s) = group {
                    *s = resolve_wildcard(s, bundle_id);
                }
            }
        }
        out
    }
}

/// `TEAM.*` becomes `TEAM.<bundle_id>`; anything else is left alone.
fn resolve_wildcard(value: &str, bundle_id: &str) -> String {
    match value.split_once('.') {
        Some((prefix, rest)) if rest.ends_with('*') => format!("{prefix}.{bundle_id}"),
        _ => value.to_string(),
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A fake profile: binary junk around an XML plist, like the real CMS envelope.
    pub fn fake_profile_bytes(app_id: &str, expires_in_past: bool) -> Vec<u8> {
        let date = if expires_in_past {
            "2001-01-01T00:00:00Z"
        } else {
            "2999-01-01T00:00:00Z"
        };
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Name</key><string>Dev Profile</string>
  <key>TeamIdentifier</key><array><string>ABCDE12345</string></array>
  <key>ExpirationDate</key><date>{date}</date>
  <key>ProvisionedDevices</key><array><string>00008103-000A1B2C3D4E5F60</string></array>
  <key>Entitlements</key>
  <dict>
    <key>application-identifier</key><string>{app_id}</string>
    <key>com.apple.developer.team-identifier</key><string>ABCDE12345</string>
    <key>get-task-allow</key><true/>
    <key>keychain-access-groups</key><array><string>ABCDE12345.*</string><string>com.apple.token</string></array>
  </dict>
</dict>
</plist>"#
        );
        let mut bytes = vec![0x30, 0x82, 0x1f, 0x00, 0x06, 0x09];
        bytes.extend_from_slice(xml.as_bytes());
        bytes.extend_from_slice(&[0xa0, 0x82, 0x0d, 0x00]);
        bytes
    }

    #[test]
    fn parses_and_resolves_wildcards() {
        let p = ProvisioningProfile::parse(&fake_profile_bytes("ABCDE12345.*", false)).unwrap();
        assert_eq!(p.name, "Dev Profile");
        assert_eq!(p.team_id, "ABCDE12345");
        assert_eq!(p.devices.len(), 1);
        assert!(p.allows_bundle_id("com.example.anything"));
        p.check_usable("com.example.app").unwrap();

        let e = p.entitlements_for("com.example.app");
        assert_eq!(
            e.get("application-identifier").unwrap().as_string(),
            Some("ABCDE12345.com.example.app")
        );
        let groups = e.get("keychain-access-groups").unwrap().as_array().unwrap();
        assert_eq!(groups[0].as_string(), Some("ABCDE12345.com.example.app"));
        assert_eq!(groups[1].as_string(), Some("com.apple.token"));
    }

    #[test]
    fn explicit_app_id_and_expiry() {
        let p = ProvisioningProfile::parse(&fake_profile_bytes("ABCDE12345.com.example.app", false))
            .unwrap();
        assert!(p.allows_bundle_id("com.example.app"));
        assert!(!p.allows_bundle_id("com.example.other"));

        let old = ProvisioningProfile::parse(&fake_profile_bytes("ABCDE12345.*", true)).unwrap();
        let err = old.check_usable("com.example.app").unwrap_err();
        assert!(err.to_string().contains("expired"), "{err}");
    }
}
