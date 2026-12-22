use std::fmt::{Display, Formatter, Result as FmtResult};

use bathbot_cache::Cache as BathbotCache;
use bathbot_psql::{
    Database,
    model::{osu::MapVersion, render::DbRenderOptions},
};
use eyre::{Report, Result, WrapErr};
use rosu_render::model::{RenderOptions, RenderResolution, RenderSkinOption, Skin, SkinInfo};
use rosu_v2::{Osu, error::OsuError};
use twilight_model::id::{Id, marker::UserMarker};

use crate::{core::Context, manager::MapError};

#[derive(Copy, Clone)]
pub struct ReplayManager {
    psql: &'static Database,
    osu: &'static Osu,
    cache: &'static BathbotCache,
}

impl ReplayManager {
    pub fn new(psql: &'static Database, osu: &'static Osu, cache: &'static BathbotCache) -> Self {
        Self { psql, osu, cache }
    }

    pub async fn get_replay(self, score_id: u64) -> Result<Option<Box<[u8]>>, ReplayError> {
        match self.psql.select_osu_replay(score_id).await {
            Ok(Some(replay)) => return Ok(Some(replay)),
            Ok(None) => {}
            Err(err) => warn!(?err, "Failed to get replay from DB"),
        }

        // If the replay of a score id was not in the database, yet we requested
        // it already, that means the score has no available replay.
        let not_contained = self
            .cache
            .insert_into_set("__requested_replay_score_ids", score_id)
            .await
            .map_err(ReplayError::AlreadyRequestedCheck)?;

        if !not_contained {
            return Ok(None);
        }

        let replay = self
            .osu
            .replay_raw(score_id)
            .await
            .map_err(ReplayError::Osu)?;

        if let Err(err) = self.psql.insert_osu_replay(score_id, &replay).await {
            warn!(?err, "Failed to insert replay into DB");
        }

        Ok(Some(replay.into_boxed_slice()))
    }

    pub async fn get_settings(self, user: Id<UserMarker>) -> Result<ReplaySettings> {
        let options = self
            .psql
            .select_user_render_settings(user)
            .await
            .wrap_err("Failed to load settings")?;

        match options {
            Some(options) => Ok(ReplaySettings::from_db(options, user)),
            None => {
                let settings = ReplaySettings::new_default(user);

                if let Err(err) = self.set_settings(user, &settings).await {
                    warn!(?err);
                }

                Ok(settings)
            }
        }
    }

    pub async fn set_settings(self, user: Id<UserMarker>, settings: &ReplaySettings) -> Result<()> {
        let db_options = DbRenderOptions::from(settings);

        self.psql
            .upsert_user_render_settings(user, &db_options)
            .await
            .wrap_err("Failed to upsert settings")
    }

    pub async fn get_video_url(&self, score_id: u64) -> Result<Option<Box<str>>> {
        self.psql
            .select_replay_video_url(score_id)
            .await
            .wrap_err("Failed to get replay video url")
    }

    /// Whether a stored o!rdr `video_url` still points at a live video.
    ///
    /// o!rdr auto-deletes old replay videos; a deleted link would otherwise be
    /// offered as "send link". Fails open: on any error the video is assumed
    /// alive, so a slow/unreachable o!rdr keeps the previous behaviour.
    pub async fn is_video_url_alive(&self, video_url: &str) -> bool {
        Context::client()
            .is_ordr_video_alive(video_url)
            .await
            .unwrap_or_else(|err| {
                warn!(
                    ?err,
                    video_url, "Failed to check o!rdr video url; assuming alive"
                );

                true
            })
    }

    /// Find the beatmap id of the map that an o!rdr render was made on.
    ///
    /// o!rdr only knows the beatmapset and the difficulty name of a render, so
    /// the difficulty is looked up within the mapset.
    pub async fn map_id_from_video_url(&self, video_url: &str) -> Result<u32, OrdrMapError> {
        let render = Context::client()
            .get_ordr_render_map(video_url)
            .await
            .map_err(OrdrMapError::Report)?
            .ok_or(OrdrMapError::UnknownRender)?;

        let versions = match Context::osu_map()
            .versions_by_mapset(render.mapset_id)
            .await
        {
            Ok(versions) => versions,
            Err(MapError::NotFound { .. }) => return Err(OrdrMapError::MapsetNotFound),
            Err(MapError::Report(err)) => return Err(OrdrMapError::Report(err)),
        };

        match find_difficulty(&versions, &render.difficulty) {
            DifficultyMatch::Found(map_id) => Ok(map_id),
            DifficultyMatch::None => Err(OrdrMapError::DifficultyNotFound),
            DifficultyMatch::Ambiguous => Err(OrdrMapError::AmbiguousDifficulty),
        }
    }

    pub async fn store_video_url(&self, score_id: u64, video_url: &str) -> Result<()> {
        self.psql
            .upsert_replay_video_url(score_id, video_url)
            .await
            .wrap_err("Failed to store replay video url")
    }
}

pub enum OrdrMapError {
    /// o!rdr does not know the render or has no map info for it
    UnknownRender,
    MapsetNotFound,
    DifficultyNotFound,
    AmbiguousDifficulty,
    Report(Report),
}

impl OrdrMapError {
    /// Message for the user, `None` if the error is not theirs to fix.
    pub const fn content(&self) -> Option<&'static str> {
        match self {
            Self::UnknownRender => Some(
                "I could not find that render on o!rdr. \
                Try giving me the map url or map id instead.",
            ),
            Self::MapsetNotFound => Some(
                "I could not find the beatmapset of that render. \
                Try giving me the map url or map id instead.",
            ),
            Self::DifficultyNotFound => Some(
                "I could not find the difficulty of that render in its mapset, \
                it might have been renamed or deleted. \
                Try giving me the map url or map id instead.",
            ),
            Self::AmbiguousDifficulty => Some(
                "The mapset of that render has multiple difficulties with the same name. \
                Try giving me the map url or map id instead.",
            ),
            Self::Report(_) => None,
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
enum DifficultyMatch {
    Found(u32),
    None,
    Ambiguous,
}

/// Pick the map named `difficulty`, ignoring casing.
///
/// Prefers a case-sensitive match if the casing alone is ambiguous.
fn find_difficulty(versions: &[MapVersion], difficulty: &str) -> DifficultyMatch {
    let mut matches = versions
        .iter()
        .filter(|v| v.version.eq_ignore_ascii_case(difficulty));

    let (Some(first), second) = (matches.next(), matches.next()) else {
        return DifficultyMatch::None;
    };

    if second.is_none() {
        return DifficultyMatch::Found(first.map_id as u32);
    }

    let mut exact = versions.iter().filter(|v| v.version == difficulty);

    match (exact.next(), exact.next()) {
        (Some(v), None) => DifficultyMatch::Found(v.map_id as u32),
        (None, _) => DifficultyMatch::Ambiguous,
        (Some(_), Some(_)) => DifficultyMatch::Ambiguous,
    }
}

pub enum ReplayError {
    Osu(OsuError),
    AlreadyRequestedCheck(Report),
}

impl ReplayError {
    pub const ALREADY_REQUESTED_TEXT: &str = "Failed to check whether replay was already requested";
}

pub struct ReplaySettings {
    options: RenderOptions,
    official_skin: ReplaySkin,
    custom_skin: Option<ReplaySkin>,
}

pub struct ReplaySkin {
    pub skin: RenderSkinOption<'static>,
    pub display_name: Box<str>,
}

impl Default for ReplaySkin {
    fn default() -> Self {
        Self {
            skin: RenderSkinOption::Official {
                name: "default".into(),
            },
            display_name: "Danser default skin (Redd glass)".into(),
        }
    }
}

impl ReplaySettings {
    pub fn new_default(discord_id: Id<UserMarker>) -> Self {
        Self {
            options: RenderOptions {
                discord_user_id: Some(discord_id.get()),
                ..Default::default()
            },
            official_skin: Default::default(),
            custom_skin: Default::default(),
        }
    }

    pub fn new_with_official_skin(
        mut options: RenderOptions,
        skin: Skin,
        discord_id: Id<UserMarker>,
    ) -> Self {
        options.discord_user_id = Some(discord_id.get());

        Self {
            options,
            official_skin: ReplaySkin {
                skin: RenderSkinOption::from(skin.skin.into_string()),
                display_name: skin.presentation_name,
            },
            custom_skin: None,
        }
    }

    pub fn new_with_custom_skin(
        mut options: RenderOptions,
        skin: SkinInfo,
        id: u32,
        discord_id: Id<UserMarker>,
    ) -> Self {
        options.discord_user_id = Some(discord_id.get());

        Self {
            options,
            official_skin: ReplaySkin::default(),
            custom_skin: Some(ReplaySkin {
                skin: RenderSkinOption::Custom { id },
                display_name: skin.name,
            }),
        }
    }

    pub fn options(&self) -> &RenderOptions {
        &self.options
    }

    pub fn options_mut(&mut self) -> &mut RenderOptions {
        &mut self.options
    }

    pub fn skin(&self, allow_custom_skin: bool) -> &ReplaySkin {
        if allow_custom_skin {
            self.custom_skin.as_ref().unwrap_or(&self.official_skin)
        } else {
            &self.official_skin
        }
    }

    pub fn official_skin(&mut self, skin: Skin) {
        self.official_skin = ReplaySkin {
            skin: RenderSkinOption::Official {
                name: skin.skin.into_string().into(),
            },
            display_name: skin.presentation_name,
        };
    }

    pub fn custom_skin(&mut self, id: u32, skin: SkinInfo) {
        self.custom_skin = Some(ReplaySkin {
            skin: RenderSkinOption::Custom { id },
            display_name: skin.name,
        });
    }

    pub fn remove_custom_skin(&mut self) {
        self.custom_skin.take();
    }

    pub fn skin_name(&self) -> (&str, Option<CustomSkinName<'_>>) {
        let custom = self.custom_skin.as_ref().map(|skin| {
            let RenderSkinOption::Custom { id } = skin.skin else {
                unreachable!()
            };

            CustomSkinName {
                name: skin.display_name.as_ref(),
                id,
            }
        });

        (self.official_skin.display_name.as_ref(), custom)
    }

    fn from_db(options: DbRenderOptions, discord_id: Id<UserMarker>) -> Self {
        let settings = RenderOptions {
            resolution: RenderResolution::HD720,
            global_volume: options.global_volume as u8,
            music_volume: options.music_volume as u8,
            hitsound_volume: options.hitsound_volume as u8,
            show_hit_error_meter: options.show_hit_error_meter,
            show_unstable_rate: options.show_unstable_rate,
            show_score: options.show_score,
            show_hp_bar: options.show_hp_bar,
            show_combo_counter: options.show_combo_counter,
            show_pp_counter: options.show_pp_counter,
            show_key_overlay: options.show_key_overlay,
            show_scoreboard: options.show_scoreboard,
            show_borders: options.show_borders,
            show_mods: options.show_mods,
            show_result_screen: options.show_result_screen,
            use_skin_cursor: options.use_skin_cursor,
            use_skin_colors: options.use_skin_colors,
            use_skin_hitsounds: options.use_skin_hitsounds,
            use_beatmap_colors: options.use_beatmap_colors,
            cursor_scale_to_cs: options.cursor_scale_to_cs,
            cursor_rainbow: options.cursor_rainbow,
            cursor_trail_glow: options.cursor_trail_glow,
            draw_follow_points: options.draw_follow_points,
            draw_combo_numbers: options.draw_combo_numbers,
            cursor_size: options.cursor_size,
            cursor_trail: options.cursor_trail,
            beat_scaling: options.beat_scaling,
            slider_merge: options.slider_merge,
            objects_rainbow: options.objects_rainbow,
            flash_objects: options.flash_objects,
            use_slider_hitcircle_color: options.use_slider_hitcircle_color,
            seizure_warning: options.seizure_warning,
            load_storyboard: options.load_storyboard,
            load_video: options.load_video,
            intro_bg_dim: options.intro_bg_dim as u8,
            ingame_bg_dim: options.ingame_bg_dim as u8,
            break_bg_dim: options.break_bg_dim as u8,
            bg_parallax: options.bg_parallax,
            show_danser_logo: options.show_danser_logo,
            skip_intro: options.skip_intro,
            cursor_ripples: options.cursor_ripples,
            slider_snaking_in: options.slider_snaking_in,
            slider_snaking_out: options.slider_snaking_out,
            show_hit_counter: options.show_hit_counter,
            show_avatars_on_scoreboard: options.show_avatars_on_scoreboard,
            show_aim_error_meter: options.show_aim_error_meter,
            play_nightcore_samples: options.play_nightcore_samples,
            show_strain_graph: options.show_strain_graph,
            show_slider_breaks: options.show_slider_breaks,
            ignore_fail: options.ignore_fail,
            discord_user_id: Some(discord_id.get()),
        };

        let official_skin = ReplaySkin {
            skin: RenderSkinOption::Official {
                name: options.official_skin_name.into(),
            },
            display_name: options.official_skin_display_name.into(),
        };

        let custom_skin = options
            .custom_skin_id
            .zip(options.custom_skin_display_name)
            .map(|(id, name)| ReplaySkin {
                skin: RenderSkinOption::Custom { id: id as u32 },
                display_name: name.into(),
            });

        Self {
            options: settings,
            official_skin,
            custom_skin,
        }
    }
}

pub struct CustomSkinName<'n> {
    name: &'n str,
    id: u32,
}

impl Display for CustomSkinName<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        write!(f, "{} (ID {})", self.name, self.id)
    }
}

impl From<&ReplaySettings> for DbRenderOptions {
    fn from(settings: &ReplaySettings) -> Self {
        let ReplaySettings {
            options,
            official_skin,
            custom_skin,
        } = settings;

        let RenderSkinOption::Official { ref name } = official_skin.skin else {
            unreachable!()
        };

        let (custom_skin_id, custom_skin_display_name) = match custom_skin {
            Some(skin) => {
                let RenderSkinOption::Custom { id } = skin.skin else {
                    unreachable!()
                };
                let name = skin.display_name.as_ref().to_string();

                (Some(id as i32), Some(name))
            }
            None => (None, None),
        };

        Self {
            official_skin_name: name.as_ref().to_string(),
            official_skin_display_name: official_skin.display_name.as_ref().to_string(),
            custom_skin_id,
            custom_skin_display_name,
            global_volume: options.global_volume as i16,
            music_volume: options.music_volume as i16,
            hitsound_volume: options.hitsound_volume as i16,
            show_hit_error_meter: options.show_hit_error_meter,
            show_unstable_rate: options.show_unstable_rate,
            show_score: options.show_score,
            show_hp_bar: options.show_hp_bar,
            show_combo_counter: options.show_combo_counter,
            show_pp_counter: options.show_pp_counter,
            show_key_overlay: options.show_key_overlay,
            show_scoreboard: options.show_scoreboard,
            show_borders: options.show_borders,
            show_mods: options.show_mods,
            show_result_screen: options.show_result_screen,
            use_skin_cursor: options.use_skin_cursor,
            use_skin_colors: options.use_skin_colors,
            use_skin_hitsounds: options.use_skin_hitsounds,
            use_beatmap_colors: options.use_beatmap_colors,
            cursor_scale_to_cs: options.cursor_scale_to_cs,
            cursor_rainbow: options.cursor_rainbow,
            cursor_trail_glow: options.cursor_trail_glow,
            draw_follow_points: options.draw_follow_points,
            draw_combo_numbers: options.draw_combo_numbers,
            cursor_size: options.cursor_size,
            cursor_trail: options.cursor_trail,
            beat_scaling: options.beat_scaling,
            slider_merge: options.slider_merge,
            objects_rainbow: options.objects_rainbow,
            flash_objects: options.flash_objects,
            use_slider_hitcircle_color: options.use_slider_hitcircle_color,
            seizure_warning: options.seizure_warning,
            load_storyboard: options.load_storyboard,
            load_video: options.load_video,
            intro_bg_dim: options.intro_bg_dim as i16,
            ingame_bg_dim: options.ingame_bg_dim as i16,
            break_bg_dim: options.break_bg_dim as i16,
            bg_parallax: options.bg_parallax,
            show_danser_logo: options.show_danser_logo,
            skip_intro: options.skip_intro,
            cursor_ripples: options.cursor_ripples,
            slider_snaking_in: options.slider_snaking_in,
            slider_snaking_out: options.slider_snaking_out,
            show_hit_counter: options.show_hit_counter,
            show_avatars_on_scoreboard: options.show_avatars_on_scoreboard,
            show_aim_error_meter: options.show_aim_error_meter,
            play_nightcore_samples: options.play_nightcore_samples,
            show_strain_graph: options.show_strain_graph,
            show_slider_breaks: options.show_slider_breaks,
            ignore_fail: options.ignore_fail,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(map_id: i32, version: &str) -> MapVersion {
        MapVersion {
            map_id,
            version: version.to_owned(),
        }
    }

    #[test]
    fn finds_difficulty_ignoring_case() {
        let versions = [version(1, "Easy"), version(2, "Insane")];

        assert_eq!(
            find_difficulty(&versions, "insane"),
            DifficultyMatch::Found(2)
        );
        assert_eq!(
            find_difficulty(&versions, "Easy"),
            DifficultyMatch::Found(1)
        );
    }

    #[test]
    fn missing_difficulty() {
        let versions = [version(1, "Easy")];

        assert_eq!(find_difficulty(&versions, "Hard"), DifficultyMatch::None);
        assert_eq!(find_difficulty(&[], "Hard"), DifficultyMatch::None);
    }

    #[test]
    fn duplicate_names_prefer_exact_casing() {
        let versions = [version(1, "Insane"), version(2, "insane")];

        assert_eq!(
            find_difficulty(&versions, "insane"),
            DifficultyMatch::Found(2)
        );
        assert_eq!(
            find_difficulty(&versions, "INSANE"),
            DifficultyMatch::Ambiguous
        );
    }

    #[test]
    fn identical_duplicate_names_are_ambiguous() {
        let versions = [version(1, "Insane"), version(2, "Insane")];

        assert_eq!(
            find_difficulty(&versions, "Insane"),
            DifficultyMatch::Ambiguous
        );
    }
}
