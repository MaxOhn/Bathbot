use std::{borrow::Cow, cell::RefCell, rc::Rc, time::Duration};

use bathbot_macros::command;
use bathbot_model::command_fields::GameModeOption;
use bathbot_util::{matcher, osu::MapIdType};
use eyre::{ContextCompat, Result, WrapErr};
use plotters::{
    coord::{Shift, types::RangedCoordf64},
    prelude::*,
};
use plotters_skia::SkiaBackend;
use rosu_pp::{
    Beatmap, Difficulty,
    any::{StrainSegment, Strains},
};
use rosu_v2::prelude::{GameMod, GameMods};
use skia_safe::{BlendMode, EncodedImageFormat, surfaces};
use twilight_model::{channel::Message, guild::Permissions};

use super::{BitMapElement, Graph, GraphMapStrains, get_map_cover};
use crate::{
    core::commands::{CommandOrigin, prefix::Args},
    util::{ChannelExt, osu::MapOrScore},
};

impl<'m> GraphMapStrains<'m> {
    async fn args(
        mode: Option<GameModeOption>,
        msg: &Message,
        args: Args<'m>,
    ) -> Result<Self, String> {
        let mut map = None;
        let mut mods = None;

        for arg in args {
            if matcher::get_osu_map_id(arg)
                .map(MapIdType::Map)
                .or_else(|| matcher::get_osu_mapset_id(arg).map(MapIdType::Set))
                .is_some()
            {
                map = Some(Cow::Borrowed(arg));
            } else if matcher::get_mods(arg).is_some() {
                mods = Some(Cow::Borrowed(arg));
            } else {
                let content = format!(
                    "Failed to parse `{arg}`.\n\
                    Be sure you specify either a valid map id, map url, or mod combination."
                );

                return Err(content);
            }
        }

        if map.is_none() {
            match MapOrScore::find_in_msg(msg).await {
                Some(MapOrScore::Map(id)) => map = Some(Cow::Owned(id.to_string())),
                Some(MapOrScore::Score { .. }) => {
                    return Err("This command does not accept score urls as argument".to_owned());
                }
                None => {}
            }
        }

        Ok(Self { map, mods, mode })
    }
}

#[command]
#[desc("Display a map's strains over time")]
#[usage("[map url / id] [+mods]")]
#[examples("240404 +hddt", "https://osu.ppy.sh/beatmapsets/902425 +hr")]
#[aliases("strains")]
#[group(Osu)]
async fn prefix_graphstrains(
    msg: &Message,
    args: Args<'_>,
    perms: Option<Permissions>,
) -> Result<()> {
    match GraphMapStrains::args(None, msg, args).await {
        Ok(args) => {
            super::graph(CommandOrigin::from_msg(msg, perms), Graph::MapStrains(args)).await
        }
        Err(content) => {
            msg.error(content).await?;

            Ok(())
        }
    }
}

#[command]
#[desc("Display a taiko map's strains over time")]
#[usage("[map url / id] [+mods]")]
#[examples("240404 +hddt", "https://osu.ppy.sh/beatmapsets/902425 +hr")]
#[aliases("strainstaiko")]
#[group(Taiko)]
async fn prefix_graphstrainstaiko(
    msg: &Message,
    args: Args<'_>,
    perms: Option<Permissions>,
) -> Result<()> {
    match GraphMapStrains::args(Some(GameModeOption::Taiko), msg, args).await {
        Ok(args) => {
            super::graph(CommandOrigin::from_msg(msg, perms), Graph::MapStrains(args)).await
        }
        Err(content) => {
            msg.error(content).await?;

            Ok(())
        }
    }
}

#[command]
#[desc("Display a ctb map's strains over time")]
#[usage("[map url / id] [+mods]")]
#[examples("240404 +hddt", "https://osu.ppy.sh/beatmapsets/902425 +hr")]
#[aliases("strainsctb", "graphstrainscatch", "strainscatch")]
#[group(Catch)]
async fn prefix_graphstrainsctb(
    msg: &Message,
    args: Args<'_>,
    perms: Option<Permissions>,
) -> Result<()> {
    match GraphMapStrains::args(Some(GameModeOption::Catch), msg, args).await {
        Ok(args) => {
            super::graph(CommandOrigin::from_msg(msg, perms), Graph::MapStrains(args)).await
        }
        Err(content) => {
            msg.error(content).await?;

            Ok(())
        }
    }
}

#[command]
#[desc("Display a mania map's strains over time")]
#[usage("[map url / id] [+mods]")]
#[examples("240404 +hddt", "https://osu.ppy.sh/beatmapsets/902425 +hr")]
#[aliases("strainsmania")]
#[group(Mania)]
async fn prefix_graphstrainsmania(
    msg: &Message,
    args: Args<'_>,
    perms: Option<Permissions>,
) -> Result<()> {
    match GraphMapStrains::args(Some(GameModeOption::Mania), msg, args).await {
        Ok(args) => {
            super::graph(CommandOrigin::from_msg(msg, perms), Graph::MapStrains(args)).await
        }
        Err(content) => {
            msg.error(content).await?;

            Ok(())
        }
    }
}

const LEGEND_H: u32 = 25;

pub async fn map_strains_graph(
    map: &Beatmap,
    mods: GameMods,
    cover_url: &str,
    w: u32,
    h: u32,
) -> Result<Vec<u8>> {
    // Always show the flashlight strains. Without adding it explicitly, the
    // flashlight segments would be all zero.
    let mut mods = mods;
    mods.insert(GameMod::FlashlightOsu(Default::default()));

    let strains = Difficulty::new()
        .mods(mods)
        .checked_strains(map)
        .context("Skip strain calculation because map is too suspicious")?;

    let cover_res = get_map_cover(cover_url, w, h).await;

    let (last_timestamp, max_strain) = strain_segments(&strains).into_iter().flatten().fold(
        (f64::MIN, f64::MIN),
        |(tstamp, strain), segment| {
            (
                f64::max(tstamp, segment.end),
                f64::max(strain, segment.strain),
            )
        },
    );

    if max_strain <= f64::EPSILON {
        bail!("no non-zero strain point");
    }

    let mut surface =
        surfaces::raster_n32_premul((w as i32, h as i32)).wrap_err("Failed to create surface")?;

    {
        let backend = Rc::new(RefCell::new(SkiaBackend::new(surface.canvas(), w, h)));
        let root = DrawingArea::from(&backend);

        // Add background
        match cover_res {
            Ok(background) => {
                let background = background.blur(2.0);
                let elem = BitMapElement::new(background, (0, 0));
                root.draw(&elem).wrap_err("Failed to draw background")?;

                let rect = Rectangle::new([(0, 0), (w as i32, h as i32)], BLACK.mix(0.75).filled());
                root.draw(&rect)
                    .wrap_err("Failed to draw darkening rectangle")?;
            }
            Err(err) => {
                warn!(?err, "Failed to get mapset cover");

                root.fill(&RGBColor(19, 43, 33))
                    .wrap_err("Failed to fill background")?;
            }
        }

        let (legend_area, graph_area) = root.split_vertically(LEGEND_H);

        let mut chart = ChartBuilder::on(&graph_area)
            .x_label_area_size(17_i32)
            .build_cartesian_2d(last_timestamp.min(1.0)..last_timestamp, 0.0_f64..max_strain)
            .wrap_err("Failed to build chart")?;

        // Mesh and labels
        let text_style = FontDesc::new(FontFamily::SansSerif, 14.0, FontStyle::Bold).color(&WHITE);

        chart
            .configure_mesh()
            .disable_y_mesh()
            .disable_y_axis()
            .set_all_tick_mark_size(3_i32)
            .light_line_style(WHITE.mix(0.0)) // hide
            .bold_line_style(WHITE.mix(0.75))
            .x_labels(10)
            .x_label_style(text_style.clone())
            .axis_style(WHITE)
            .x_label_formatter(&|timestamp| {
                if timestamp.abs() < f64::EPSILON {
                    return String::new();
                }

                let d = Duration::from_millis(*timestamp as u64);
                let minutes = d.as_secs() / 60;
                let seconds = d.as_secs() % 60;

                format!("{minutes}:{seconds:0>2}")
            })
            .draw()
            .wrap_err("Failed to draw mesh")?;

        draw_mode_strains(
            &backend,
            &mut chart,
            &strains,
            &legend_area,
            &text_style,
            last_timestamp,
            (w / 4) as usize,
        )?;
    }

    let png_bytes = surface
        .image_snapshot()
        .encode(None, EncodedImageFormat::PNG, None)
        .wrap_err("Failed to encode image")?
        .to_vec();

    Ok(png_bytes)
}

fn strain_segments(strains: &Strains) -> Vec<&[StrainSegment]> {
    match strains {
        Strains::Osu(strains) => vec![
            &strains.aim[..],
            &strains.aim_no_sliders[..],
            &strains.speed[..],
            &strains.flashlight[..],
            &strains.reading[..],
        ],
        Strains::Taiko(strains) => vec![
            &strains.color[..],
            &strains.reading[..],
            &strains.rhythm[..],
            &strains.stamina[..],
            &strains.single_color_stamina[..],
        ],
        Strains::Catch(strains) => vec![&strains.movement[..]],
        Strains::Mania(strains) => vec![&strains.strains[..]],
    }
}

/// Resample piecewise-constant strain segments onto a uniform time grid so
/// that the point count stays around the chart's pixel width no matter how
/// many objects the map has.
///
/// The maximum strain of each bucket is kept so thin spikes between grid
/// points are not lost to aliasing.
fn resample_segments(
    segments: &[StrainSegment],
    last_timestamp: f64,
    buckets: usize,
) -> Vec<(f64, f64)> {
    let dt = last_timestamp / buckets as f64;
    let mut maxes = vec![0.0; buckets + 1];

    for segment in segments {
        let start = f64::clamp(f64::floor(segment.start / dt), 0.0, buckets as f64) as usize;
        let end = f64::clamp(f64::floor(segment.end / dt), 0.0, buckets as f64) as usize;

        for max in &mut maxes[start..=end] {
            *max = f64::max(*max, segment.strain);
        }
    }

    (0..=buckets)
        .map(|bucket| (bucket as f64 * dt, maxes[bucket]))
        .collect()
}

/// Resample two strain curves onto the same uniform time grid and return the
/// pointwise difference `a - b`, clamped to non-negative.
///
/// Used to visualize the strain contributed by slider travel
/// (`aim - aim_no_sliders`). Both curves are resampled with the same
/// max-per-bucket rule so the subtraction stays aligned even though the two
/// skills split into sections at different boundaries.
fn resample_segments_diff(
    a: &[StrainSegment],
    b: &[StrainSegment],
    last_timestamp: f64,
    buckets: usize,
) -> Vec<(f64, f64)> {
    let a = resample_segments(a, last_timestamp, buckets);
    let b = resample_segments(b, last_timestamp, buckets);

    a.into_iter()
        .zip(b)
        .map(|((t, va), (_, vb))| (t, f64::max(0.0, va - vb)))
        .collect()
}

fn draw_mode_strains(
    backend: &Rc<RefCell<SkiaBackend<'_>>>,
    chart: &mut ChartContext<'_, SkiaBackend<'_>, Cartesian2d<RangedCoordf64, RangedCoordf64>>,
    strains: &Strains,
    legend_area: &DrawingArea<SkiaBackend<'_>, Shift>,
    text_style: &TextStyle<'_>,
    last_timestamp: f64,
    buckets: usize,
) -> Result<()> {
    let mut legend_x: i32 = 8;

    macro_rules! draw_line {
        ( $label:literal, $segments:expr, $color:ident ) => {{
            if !$segments.is_empty() {
                draw_points(
                    backend,
                    chart,
                    resample_segments($segments, last_timestamp, buckets),
                    $label,
                    $color,
                )?;
                draw_line(legend_area, $label, $color, text_style, &mut legend_x)?;
            }
        }};
    }

    fn draw_points(
        backend: &Rc<RefCell<SkiaBackend<'_>>>,
        chart: &mut ChartContext<'_, SkiaBackend<'_>, Cartesian2d<RangedCoordf64, RangedCoordf64>>,
        points: Vec<(f64, f64)>,
        label: &str,
        color: RGBColor,
    ) -> Result<()> {
        backend
            .borrow_mut()
            .set_blend_mode(Some(BlendMode::Lighten));

        let series =
            AreaSeries::new(points, 0.0, color.mix(0.20)).border_style(color.stroke_width(2));

        chart
            .draw_series(series)
            .wrap_err_with(|| format!("Failed to draw {label} series"))?;

        backend.borrow_mut().set_blend_mode(None);

        Ok(())
    }

    fn draw_line(
        legend_area: &DrawingArea<SkiaBackend<'_>, Shift>,
        label: &str,
        color: RGBColor,
        text_style: &TextStyle<'_>,
        legend_x: &mut i32,
    ) -> Result<()> {
        let rect = Rectangle::new(
            [
                (*legend_x, (LEGEND_H as f32 * 0.42) as i32),
                (*legend_x + 16, (LEGEND_H as f32 * 0.58) as i32),
            ],
            color.filled(),
        );

        legend_area
            .draw(&rect)
            .wrap_err("Failed to draw legend rectangle")?;

        *legend_x += 26;

        let ((min_x, min_y), (max_x, max_y)) = text_style
            .font
            .layout_box(label)
            .wrap_err("Failed to get legend layout box")?;

        let width = max_x - min_x;
        let height = max_y - min_y;

        let text_pos = (*legend_x, (LEGEND_H as i32 - 8 - height));

        legend_area
            .draw_text(label, text_style, text_pos)
            .wrap_err("Failed to draw legend text")?;

        *legend_x += width + 10;

        Ok(())
    }

    match strains {
        Strains::Osu(strains) => {
            draw_line!("Aim", &strains.aim, CYAN);

            // The strain contributed by slider travel, i.e.
            // `aim - aim_no_sliders` resampled onto a common time grid.
            if !strains.aim.is_empty() || !strains.aim_no_sliders.is_empty() {
                draw_points(
                    backend,
                    chart,
                    resample_segments_diff(
                        &strains.aim,
                        &strains.aim_no_sliders,
                        last_timestamp,
                        buckets,
                    ),
                    "Aim (Sliders)",
                    GREEN,
                )?;
                draw_line(
                    legend_area,
                    "Aim (Sliders)",
                    GREEN,
                    text_style,
                    &mut legend_x,
                )?;
            }

            draw_line!("Speed", &strains.speed, RED);
            draw_line!("Flashlight", &strains.flashlight, MAGENTA);
            draw_line!("Reading", &strains.reading, YELLOW);
        }
        Strains::Taiko(strains) => {
            draw_line!("Stamina", &strains.stamina, RED);
            draw_line!(
                "Stamina (Single color)",
                &strains.single_color_stamina,
                BLUE
            );
            draw_line!("Color", &strains.color, YELLOW);
            draw_line!("Rhythm", &strains.rhythm, CYAN);
            draw_line!("Reading", &strains.reading, GREEN);
        }
        Strains::Catch(strains) => draw_line!("Movement", &strains.movement, CYAN),
        Strains::Mania(strains) => draw_line!("Strain", &strains.strains, MAGENTA),
    }

    Ok(())
}
