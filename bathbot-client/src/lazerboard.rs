use std::time::Duration;

use eyre::{Report, Result, WrapErr, eyre};
use rosu_v2::model::GameMode;
use serde::{Deserialize, Serialize};

use crate::{Client, site::Site};

const LAZERBOARD_API: &str = "https://lazerboard.melguy.com/api";

/// Lazerboard can be slow for users with many scores.
const TIMEOUT: Duration = Duration::from_secs(15);

/// How often a user is within the top N of lazer map leaderboards.
///
/// Lazerboard only provides the bounds 1, 3, 8, 25, 50, and 100.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct LazerboardTopCounts {
    pub top1: u32,
    pub top8: u32,
    pub top25: u32,
    pub top50: u32,
    pub top100: u32,
}

impl Client {
    /// Request the top counts of a user's lazer scores from [Lazerboard].
    ///
    /// Returns `None` if Lazerboard does not know any scores of the user. This
    /// is also what Lazerboard reports for users that it never seeded so
    /// callers are expected to fall back to something else.
    ///
    /// [Lazerboard]: https://lazerboard.melguy.com/docs/
    pub async fn get_lazerboard_top_counts(
        &self,
        user_id: u32,
        mode: GameMode,
    ) -> Result<Option<LazerboardTopCounts>> {
        let url = format!("{LAZERBOARD_API}/Users/{user_id}/stats");

        let body = StatsBody {
            modes: [mode as u8],
            rank_range: [1, 100],
            // osustats includes converts so do the same. Otherwise taiko and
            // catch counts would be a fraction of what osustats reports.
            exclude_converts: false,
        };

        let json = serde_json::to_vec(&body).wrap_err("Failed to serialize lazerboard body")?;
        let post_fut = self.make_json_post_request(url, Site::Lazerboard, json);

        let bytes = match tokio::time::timeout(TIMEOUT, post_fut).await {
            Ok(Ok(bytes)) => bytes,
            Ok(Err(err)) => return Err(Report::new(err).wrap_err("Failed to get lazerboard stats")),
            Err(_) => bail!("Timeout while waiting for lazerboard stats"),
        };

        let stats: StatsResponse = serde_json::from_slice(&bytes).wrap_err_with(|| {
            let body = String::from_utf8_lossy(&bytes);

            format!("Failed to deserialize lazerboard stats: {body}")
        })?;

        stats.top_counts()
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StatsBody {
    modes: [u8; 1],
    rank_range: [u32; 2],
    exclude_converts: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatsResponse {
    rank_distribution: Option<Vec<RankStats>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RankStats {
    rank_bound: u32,
    count: u32,
}

impl StatsResponse {
    fn top_counts(&self) -> Result<Option<LazerboardTopCounts>> {
        let distribution = self.rank_distribution.as_deref().unwrap_or_default();

        let count = |bound: u32| {
            distribution
                .iter()
                .find(|stats| stats.rank_bound == bound)
                .map(|stats| stats.count)
                .ok_or_else(|| eyre!("Missing rank bound {bound} in lazerboard stats"))
        };

        if distribution.is_empty() {
            return Ok(None);
        }

        let counts = LazerboardTopCounts {
            top1: count(1)?,
            top8: count(8)?,
            top25: count(25)?,
            top50: count(50)?,
            top100: count(100)?,
        };

        Ok((counts.top100 > 0).then_some(counts))
    }
}

#[cfg(test)]
mod tests {
    use super::{LazerboardTopCounts, StatsResponse};

    fn parse(json: &str) -> StatsResponse {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn known_user() {
        let stats = parse(
            r#"{"history":[],"rankDistribution":[
                {"rankBound":1,"count":788},{"rankBound":3,"count":1324},
                {"rankBound":8,"count":1709},{"rankBound":25,"count":2154},
                {"rankBound":50,"count":2415},{"rankBound":100,"count":2683}
            ],"starsDistribution":[]}"#,
        );

        let expected = LazerboardTopCounts {
            top1: 788,
            top8: 1709,
            top25: 2154,
            top50: 2415,
            top100: 2683,
        };

        assert_eq!(stats.top_counts().unwrap(), Some(expected));
    }

    #[test]
    fn unknown_user_has_only_zeros() {
        let stats = parse(
            r#"{"rankDistribution":[
                {"rankBound":1,"count":0},{"rankBound":3,"count":0},
                {"rankBound":8,"count":0},{"rankBound":25,"count":0},
                {"rankBound":50,"count":0},{"rankBound":100,"count":0}
            ]}"#,
        );

        assert_eq!(stats.top_counts().unwrap(), None);
    }

    #[test]
    fn missing_distribution() {
        assert_eq!(parse("{}").top_counts().unwrap(), None);
        assert_eq!(
            parse(r#"{"rankDistribution":null}"#).top_counts().unwrap(),
            None
        );
    }

    #[test]
    fn missing_bound_is_an_error() {
        let stats = parse(r#"{"rankDistribution":[{"rankBound":1,"count":5}]}"#);

        assert!(stats.top_counts().is_err());
    }
}
