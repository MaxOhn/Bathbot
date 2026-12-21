use std::time::Duration;

use eyre::{Result, WrapErr};
use serde::Deserialize;
use tokio::time::timeout;

use crate::{Client, site::Site};

const ORDR_RENDERS_URL: &str = "https://apis.issou.best/ordr/renders";

/// How long to wait for the o!rdr API before giving up.
///
/// The hyper client has no timeout of its own, so a slow o!rdr would otherwise
/// stall the render interaction.
const ORDR_PROBE_TIMEOUT: Duration = Duration::from_secs(4);

impl Client {
    /// Whether the stored o!rdr `video_url` still points at a real video.
    ///
    /// o!rdr auto-deletes old replay videos. The stored `video_url` is a
    /// watch-page (`https://link.issou.best/{link}`) so we look up the render
    /// by its link through the o!rdr API and check its `removed` flag.
    ///
    /// A link that o!rdr does not know of at all is treated as dead. Any
    /// request/parse error is returned so the caller can decide how to fail;
    /// the bot's `ReplayManager::is_video_url_alive` fails open on errors.
    pub async fn is_ordr_video_alive(&self, video_url: &str) -> Result<bool> {
        let Some(link) = extract_link(video_url) else {
            // Not a link we can look up; nothing to tell it is dead.
            return Ok(true);
        };

        let url = format!("{ORDR_RENDERS_URL}?link={link}");
        let request = self.make_get_request(url, Site::Ordr);

        let bytes = timeout(ORDR_PROBE_TIMEOUT, request)
            .await
            .wrap_err("Timed out fetching o!rdr render")?
            .wrap_err("Failed to fetch o!rdr render")?;

        let list: RenderList = serde_json::from_slice(&bytes).wrap_err_with(|| {
            let body = String::from_utf8_lossy(&bytes);

            format!("Failed to deserialize o!rdr render list: {body}")
        })?;

        Ok(list.is_alive())
    }
}

#[derive(Deserialize)]
struct RenderList {
    renders: Vec<RenderEntry>,
}

#[derive(Deserialize)]
struct RenderEntry {
    removed: bool,
}

impl RenderList {
    fn is_alive(&self) -> bool {
        self.renders.first().is_some_and(|render| !render.removed)
    }
}

/// Extract the link id from an o!rdr watch-page url, e.g. `LHCWHb` from
/// `https://link.issou.best/LHCWHb`.
fn extract_link(video_url: &str) -> Option<&str> {
    let link = video_url
        .trim()
        .split(['?', '#'])
        .next()?
        .trim_end_matches('/')
        .rsplit('/')
        .next()?;

    (!link.is_empty() && link.bytes().all(|b| b.is_ascii_alphanumeric())).then_some(link)
}

#[cfg(test)]
mod tests {
    use super::{RenderList, extract_link};

    #[test]
    fn link_from_watch_page() {
        assert_eq!(
            extract_link("https://link.issou.best/LHCWHb"),
            Some("LHCWHb")
        );
        assert_eq!(
            extract_link("https://link.issou.best/LHCWHb/"),
            Some("LHCWHb")
        );
        assert_eq!(extract_link("https://link.issou.best/"), None);
        assert_eq!(extract_link(""), None);
    }

    #[test]
    fn removed_flag() {
        let live: RenderList = serde_json::from_str(r#"{"renders":[{"removed":false}]}"#).unwrap();
        let dead: RenderList = serde_json::from_str(r#"{"renders":[{"removed":true}]}"#).unwrap();
        let none: RenderList = serde_json::from_str(r#"{"renders":[]}"#).unwrap();

        assert!(live.is_alive());
        assert!(!dead.is_alive());
        assert!(!none.is_alive());
    }
}
