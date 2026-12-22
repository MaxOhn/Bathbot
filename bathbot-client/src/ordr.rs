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

        let list: RenderList = self.get_ordr_render_list(link).await?;

        Ok(list.is_alive())
    }

    /// The beatmapset and difficulty name of the render behind the o!rdr
    /// watch-page `video_url`, e.g. `https://link.issou.best/ynMAhC`.
    ///
    /// Returns `None` if the url is not a watch-page or o!rdr does not know of
    /// the render. Removed videos still carry their map info.
    pub async fn get_ordr_render_map(&self, video_url: &str) -> Result<Option<OrdrRenderMap>> {
        let Some(link) = extract_link(video_url) else {
            return Ok(None);
        };

        let list: RenderMapList = self.get_ordr_render_list(link).await?;

        Ok(list.into_map())
    }

    async fn get_ordr_render_list<T: serde::de::DeserializeOwned>(&self, link: &str) -> Result<T> {
        let url = format!("{ORDR_RENDERS_URL}?link={link}");
        let request = self.make_get_request(url, Site::Ordr);

        let bytes = timeout(ORDR_PROBE_TIMEOUT, request)
            .await
            .wrap_err("Timed out fetching o!rdr render")?
            .wrap_err("Failed to fetch o!rdr render")?;

        serde_json::from_slice(&bytes).wrap_err_with(|| {
            let body = String::from_utf8_lossy(&bytes);

            format!("Failed to deserialize o!rdr render list: {body}")
        })
    }
}

/// The map a render was made on.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OrdrRenderMap {
    pub mapset_id: u32,
    /// Difficulty name of the replayed map.
    pub difficulty: String,
}

#[derive(Deserialize)]
struct RenderMapList {
    renders: Vec<RenderMapEntry>,
}

#[derive(Deserialize)]
struct RenderMapEntry {
    // Despite the name, o!rdr stores the id of the beatmapset here
    #[serde(rename = "mapID", default)]
    map_id: u32,
    #[serde(rename = "replayDifficulty", default)]
    replay_difficulty: String,
}

impl RenderMapList {
    fn into_map(self) -> Option<OrdrRenderMap> {
        let render = self.renders.into_iter().next()?;

        (render.map_id != 0 && !render.replay_difficulty.is_empty()).then_some(OrdrRenderMap {
            mapset_id: render.map_id,
            difficulty: render.replay_difficulty,
        })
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
    use super::{OrdrRenderMap, RenderList, RenderMapList, extract_link};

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

    #[test]
    fn link_from_ordr_watch_page() {
        assert_eq!(
            extract_link("https://ordr.issou.best/watch/Dkz6vj"),
            Some("Dkz6vj")
        );
    }

    #[test]
    fn render_map_from_response() {
        // Shape of a real response, reduced to the relevant fields
        let json = r#"{"renders":[{"renderID":2200481,"removed":true,"mapLink":"https://dl2.issou.best/ordr/maps/968171.osz","mapTitle":"Mizuoto to Curtain","mapID":968171,"replayDifficulty":"Insane","replayMods":"DT"}]}"#;
        let list: RenderMapList = serde_json::from_str(json).unwrap();

        assert_eq!(
            list.into_map(),
            Some(OrdrRenderMap {
                mapset_id: 968171,
                difficulty: "Insane".to_owned(),
            })
        );
    }

    #[test]
    fn no_render_map_for_unknown_link() {
        let list: RenderMapList = serde_json::from_str(r#"{"renders":[]}"#).unwrap();

        assert_eq!(list.into_map(), None);
    }

    #[test]
    fn no_render_map_without_info() {
        let json = r#"{"renders":[{"removed":false}]}"#;
        let list: RenderMapList = serde_json::from_str(json).unwrap();

        assert_eq!(list.into_map(), None);
    }
}
