//! Manual, per-model lookup. Treat the public Synapse module as bounded text.
//! Only fetch a hash-named file under that same model. Never run a script,
//! follow a redirect, fetch the updater, or open a page without a second click.
use super::{PRODUCT_HOST, Version};
use anyhow::{Context, Result, ensure};
use std::{io::Read, time::Duration};
use ureq::Agent;

#[derive(Debug, Default, PartialEq)]
pub struct Publication {
    pub device: Option<Version>,
    pub receiver: Option<Version>,
    pub guide: Option<String>,
    pub requires: Vec<u16>,
}

fn get(agent: &Agent, url: &str, limit: u64) -> Result<String> {
    let mut response = agent.get(url).call().context("Could not reach Razer")?;
    ensure!(
        response.status().is_success(),
        "Razer returned {}",
        response.status()
    );
    let mut text = String::new();
    response
        .body_mut()
        .as_reader()
        .take(limit + 1)
        .read_to_string(&mut text)?;
    ensure!(
        text.len() as u64 <= limit,
        "Unexpectedly large response from Razer"
    );
    Ok(text)
}

pub fn check(model: u16) -> Result<Publication> {
    let agent = Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(12)))
        .user_agent("UnSynapsed")
        .build()
        .new_agent();
    let base = format!("{PRODUCT_HOST}/{model}/mw");
    let html = get(&agent, &format!("{base}/index.html"), 250_000)?;
    let name = module(&html).context("Razer's product page format has changed")?;
    let source = get(&agent, &format!("{base}/{name}"), 5_000_000)?;
    let mut listing = parse(model, &source)?;
    listing.guide = listing
        .guide
        .and_then(|link| resolve_article(&agent, model, link));
    Ok(listing)
}

fn module(html: &str) -> Option<&str> {
    let mut names = html.split("<script").skip(1).filter_map(|s| {
        let tag = s.split_once('>')?.0;
        let src = tag.split_once("src=\"")?.1.split_once('"')?.0;
        let name = src.strip_prefix("./").unwrap_or(src);
        let hash = name
            .strip_prefix("static/js/")
            .unwrap_or(name)
            .strip_prefix("main.")?
            .strip_suffix(".js")?;
        ((6..=64).contains(&hash.len()) && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            .then_some(name)
    });
    let main = names.next()?;
    names.next().is_none().then_some(main)
}

fn guide(url: &str) -> Option<String> {
    // Razer publishes both shortlinks and full article URLs. Never use
    // the "url" download field, and discard free-form article suffixes.
    let url = url.trim();
    if let Some(id) = url
        .strip_prefix("https://rzr.to/")
        .or_else(|| url.strip_prefix("http://rzr.to/"))
    {
        return ((1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric()))
            .then(|| format!("https://rzr.to/{id}"));
    }
    let base = "https://mysupport.razer.com/app/answers/detail/a_id/";
    let id = url
        .strip_prefix(base)?
        .split(['/', '?', '#'])
        .next()?
        .parse::<u32>()
        .ok()?;
    (id != 0).then(|| format!("{base}{id}"))
}

// Resolve only Razer shortlinks, without following redirects to a download.
// A missing or untrusted destination still leaves the model search available.
fn resolve_article(agent: &Agent, model: u16, mut url: String) -> Option<String> {
    for _ in 0..2 {
        if !url.starts_with("https://rzr.to/") {
            break;
        }
        let response = agent.head(&url).call().ok()?;
        if !response.status().is_redirection() {
            return None;
        }
        url = guide(response.headers().get("location")?.to_str().ok()?)?;
    }
    let article = url.strip_prefix("https://mysupport.razer.com/app/answers/detail/a_id/")?;
    // Some guides are copied across unrelated models or generations.
    // Leave the model-specific Support search in place for those instead.
    let reused = matches!(
        (model, article),
        (0xf1, "6387")
            | (0x1025 | 0x1030, "15029")
            | (0xa5a, "13705")
            | (0x532 | 0x55a | 0x5a3, "13176")
            | (0x2e1, "19866")
            | (0xdd | 0xb00a, "15091")
    );
    (!reused).then_some(url)
}

fn version(value: &str) -> Option<Version> {
    let mut numbers = value.strip_prefix('v').unwrap_or(value).split('.');
    let mut parts = [0; 4];
    for part in &mut parts {
        let n = numbers.next()?;
        if !n.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *part = n.parse().ok()?;
    }
    (numbers.next().is_none() && parts != [0; 4] && parts != [255; 4]).then_some(Version(parts))
}

// Read just the top-level literal fields. EC and BIOS entries can have
// their own version and links nested inside the same object.
fn fields(text: &str) -> Option<Vec<(&str, &str)>> {
    let mut pairs = vec![];
    let mut start = 0;
    let mut depth = 0u32;
    let mut quoted = None;
    let mut escaped = false;
    for (i, byte) in text.bytes().take(32_768).enumerate() {
        if let Some(q) = quoted {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == q {
                quoted = None;
            }
            continue;
        }
        match byte {
            b'"' | b'\'' | 96 => quoted = Some(byte),
            b'{' | b'[' | b'(' => depth += 1,
            b',' | b'}' if depth == 0 => {
                let part = text[start..i].trim();
                if !part.is_empty() {
                    let (name, value) = part.split_once(':')?;
                    pairs.push((name.trim().trim_matches('"'), value.trim()));
                }
                if byte == b'}' {
                    return Some(pairs);
                }
                start = i + 1;
            }
            b'}' | b']' | b')' => depth = depth.checked_sub(1)?,
            _ => (),
        }
    }
    None
}

fn parse(model: u16, source: &str) -> Result<Publication> {
    // Match both numeric fields in one object. Modules can also contain
    // IDs of other devices, including compatible docks and receivers.
    let product = format!("productId:{model}");
    ensure!(
        source.split(['{', '}']).any(|part| {
            let has = |field| part.split(',').any(|s| s.trim() == field);
            has("vendorId:5426")
                && (has(&product)
                // Mamba HyperFlux shares one module between its two IDs.
                || (model == 0x69 && has("productId:104") && has("dongleId:105")))
        }),
        "Could not confirm the model in Razer's response"
    );
    let mut objects = source.split("latestFirmwareInfo:{").skip(1);
    let Some(text) = objects.next() else {
        return Ok(Publication::default());
    };
    ensure!(
        objects.next().is_none(),
        "Ambiguous firmware information from Razer"
    );
    let pairs = fields(text).context("Incomplete firmware information from Razer")?;
    for key in [
        "version",
        "versionDevice",
        "versionDongle",
        "requiredConnectedDevices",
        "guide",
    ] {
        ensure!(
            pairs.iter().filter(|(name, _)| *name == key).count() <= 1,
            "Conflicting firmware information from Razer"
        );
    }
    let field = |key: &str| pairs.iter().find(|(name, _)| *name == key).map(|(_, v)| *v);
    let literal = |key: &str| field(key)?.strip_prefix('"')?.strip_suffix('"');
    let device = if field("versionDevice").is_some() || field("versionDongle").is_some() {
        literal("versionDevice")
    } else {
        literal("version")
    };
    let requires = field("requiredConnectedDevices")
        .unwrap_or("[]")
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .context("Unknown firmware prerequisites")?
        .split(',')
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::parse)
        .collect::<Result<_, _>>()?;
    Ok(Publication {
        device: device.and_then(version),
        receiver: literal("versionDongle").and_then(version),
        guide: literal("guide").and_then(guide),
        requires,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sources_are_restricted_to_the_selected_model_and_razer_articles() {
        for name in ["main.1aa0156ace0044792ebd.js", "static/js/main.123abc.js"] {
            let tag = format!(r#"<script defer="defer" src="./{name}"></script>"#);
            assert_eq!(module(&tag), Some(name));
            assert!(module(&tag.repeat(2)).is_none());
        }
        for name in [
            "../main.123abc.js",
            "https://example.org/main.123abc.js",
            "main.123abc.js?x",
            "main.abc/z123.js",
        ] {
            assert!(module(&format!(r#"<script src="{name}">"#)).is_none());
        }
        assert_eq!(
            guide("http://rzr.to/BlackSharkV3XXboxFW ").as_deref(),
            Some("https://rzr.to/BlackSharkV3XXboxFW")
        );
        for link in [
            "http://other.org/a",
            "https://rzr.to/../../x",
            "https://rzr.to/abc#x",
            "https://rzr.to@elsewhere/abc",
            "https://mysupport.razer.com/app/answers/detail/a_id/0",
        ] {
            assert!(guide(link).is_none());
        }
        assert_eq!(
            guide("https://mysupport.razer.com/app/answers/detail/a_id/6110/kw/name").unwrap(),
            "https://mysupport.razer.com/app/answers/detail/a_id/6110"
        );
    }

    #[test]
    fn stale_articles_and_conflicting_model_fields_cannot_offer_updates() {
        let agent = Agent::new_with_defaults();
        let old = "https://mysupport.razer.com/app/answers/detail/a_id/6387";
        assert_eq!(
            resolve_article(&agent, 0xa4, old.to_owned()).as_deref(),
            Some(old)
        );
        assert!(resolve_article(&agent, 0xf1, old.to_owned()).is_none());
        for bad in [
            "{productId:1,vendorId:54260}",
            "{vendorId:5426,productId:2},{productId:1,vendorId:123}",
            "{vendorId:5426,productId:1,latestFirmwareInfo:{version:\"1.0.0.0\",version:\"1.2.0.0\"}}",
        ] {
            assert!(parse(1, bad).is_err());
        }
    }

    #[test]
    fn separate_versions_are_numeric_and_a_download_is_never_a_guide() -> Result<()> {
        let source = r#"productId:1392,vendorId:5426,latestFirmwareInfo:{version:"v1.1.2_r1",versionDongle:"1.1.1.0",versionDevice:"1.1.2.0",url:"https://rzr.to/download",releaseDate:new Date("2023").valueOf(),requiredConnectedDevices:[207]}"#;
        let m = parse(1392, source)?;
        assert_eq!(m.device, Some(Version([1, 1, 2, 0])));
        assert_eq!(m.receiver, Some(Version([1, 1, 1, 0])));
        assert_eq!(m.requires, [207]);
        assert!(m.guide.is_none());
        assert!(parse(139, source).is_err());
        assert!(parse(1392, &source.repeat(2)).is_err());
        assert!(parse(1392, source.trim_end_matches('}')).is_err());
        assert!(
            parse(1392, &source.replace("1.1.2.0", "1.1"))
                .unwrap()
                .device
                .is_none()
        );
        assert!(version("1.10.0.0106") > version("1.9.0.255"));
        for v in [
            "",
            "1.2",
            "1.2.0.0.0",
            "0.0.0.0",
            "255.255.255.255",
            "1.2.3.4_extra",
        ] {
            assert!(version(v).is_none());
        }
        Ok(())
    }

    #[test]
    fn nested_bios_and_ec_updates_never_replace_device_metadata() -> Result<()> {
        let s = r#"productId:710,vendorId:5426,latestFirmwareInfo:{additional:[{type:"bios",version:"1.08",guide:"https://rzr.to/wrong"}],releaseNotes:[{en:"new, } feature"}],version:"1.8.0.0",guide:"https://rzr.to/k1kflh"}"#;
        let m = parse(710, s)?;
        assert_eq!(m.device, Some(Version([1, 8, 0, 0])));
        assert_eq!(m.guide.as_deref(), Some("https://rzr.to/k1kflh"));
        assert_eq!(
            parse(710, "productId:710,vendorId:5426")?,
            Publication::default()
        );
        Ok(())
    }
}
