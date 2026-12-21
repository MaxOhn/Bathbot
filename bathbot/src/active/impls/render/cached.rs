use std::{fmt::Write, mem};

use bathbot_util::{
    Authored, BucketName, EmbedBuilder, MessageBuilder,
    constants::{GENERAL_ISSUE, ORDR_ISSUE, OSU_API_ISSUE},
};
use eyre::{ContextCompat, Report, Result, WrapErr};
use rosu_v2::error::OsuError;
use twilight_model::{
    channel::message::{
        Component,
        component::{ActionRow, Button, ButtonStyle},
    },
    id::{Id, marker::UserMarker},
};

use crate::{
    active::{BuildPage, ComponentResult, IActiveMessage, response::ActiveResponse},
    commands::osu::{
        OngoingRender, ProgressResponse, RENDERER_NAME, RenderStatus, RenderStatusInner,
        ordr_error_content,
    },
    core::{Context, commands::OwnedCommandOrigin},
    manager::ReplayError,
    util::{ComponentExt, InteractionToken, interaction::InteractionComponent},
};

pub struct CachedRender {
    score_id: u64,
    video_url: Box<str>,
    msg_owner: Id<UserMarker>,
    done: bool,
    delete_updates: bool,
}

impl CachedRender {
    pub fn new(
        score_id: u64,
        video_url: Box<str>,
        delete_updates: bool,
        msg_owner: Id<UserMarker>,
    ) -> Self {
        Self {
            score_id,
            video_url,
            delete_updates,
            msg_owner,
            done: false,
        }
    }

    async fn send_link(&mut self, component: &mut InteractionComponent) -> Result<()> {
        // Anyone, not only the msg_owner, is allowed to use this

        let mut video_url = mem::take(&mut self.video_url).into_string();
        let _ = write!(video_url, " <@{}>", self.msg_owner);

        let builder = MessageBuilder::new()
            .content(video_url)
            .embed(None)
            .components(Vec::new());

        if let Err(err) = component.callback(builder).await {
            return Err(Report::new(err).wrap_err("Failed to callback component"));
        }

        self.done = true;

        Ok(())
    }

    async fn render_anyway(&mut self, component: &mut InteractionComponent) -> Result<()> {
        let owner = component.user_id()?;

        // When this message came from the render button on a score embed, the
        // cooldown was already taken for that click so checking again would
        // charge the user twice. The `/render` command only looks up the cache
        // before taking the cooldown, so it still needs the check here.
        let cooldown = if self.delete_updates {
            None
        } else {
            Context::check_ratelimit(owner, BucketName::Render)
        };

        if let Some(cooldown) = cooldown {
            let content = format!(
                "Rendering is on cooldown for you <@{owner}>, try again in {cooldown} seconds"
            );

            let embed = EmbedBuilder::new().description(content).color_red();
            let builder = MessageBuilder::new().embed(embed);

            component.defer().await?;

            return InteractionToken::from(&*component)
                .reply(builder, component.permissions)
                .await
                .map(|_| ())
                .wrap_err("Failed to reply for render cooldown error");
        }

        let builder = MessageBuilder::new()
            .content("Rendering anyway...")
            .components(Vec::new());

        component.callback(builder).await?;
        self.done = true;

        let mut status = RenderStatus::new_preparing_replay();

        let replay_manager = Context::replay();
        let replay_fut = replay_manager.get_replay(self.score_id);
        let settings_fut = replay_manager.get_settings(owner);

        let (replay_res, settings_res) = tokio::join!(replay_fut, settings_fut);

        let replay = match replay_res {
            Ok(Some(replay)) => replay,
            Ok(None) => {
                let embed = EmbedBuilder::new()
                    .color_red()
                    .description("Looks like the replay for that score is not available");

                let builder = MessageBuilder::new().embed(embed);
                component.update(builder).await?;

                return Ok(());
            }
            Err(err) => {
                let (content, err) = match err {
                    ReplayError::AlreadyRequestedCheck(err) => (
                        GENERAL_ISSUE,
                        Some(err.wrap_err(ReplayError::ALREADY_REQUESTED_TEXT)),
                    ),
                    ReplayError::Osu(OsuError::NotFound) => ("Found no score with that id", None),
                    ReplayError::Osu(err) => (
                        OSU_API_ISSUE,
                        Some(Report::new(err).wrap_err("Failed to get replay")),
                    ),
                };

                let embed = EmbedBuilder::new().color_red().description(content);
                let builder = MessageBuilder::new().embed(embed);
                let _ = component.update(builder).await;

                return match err {
                    Some(err) => Err(err),
                    None => return Ok(()),
                };
            }
        };

        let settings = match settings_res {
            Ok(settings) => settings,
            Err(err) => {
                let embed = EmbedBuilder::new().color_red().description(GENERAL_ISSUE);
                let builder = MessageBuilder::new().embed(embed);
                let _ = component.update(builder).await;

                return Err(err);
            }
        };

        // Just a status update, no need to propagate an error
        status.set(RenderStatusInner::CommissioningRender);

        // The button's `@original` is the pre-existing message this button
        // lives in, whose webhook edit 403s in group / stranger DMs.
        // Ride the progress on a fresh followup instead and edit it by
        // ID.
        let token = InteractionToken::from(&*component);

        let response = match token
            .reply(status.as_message(), component.permissions)
            .await
        {
            Ok(response) => match response.model().await {
                Ok(msg) => Some(msg),
                Err(err) => {
                    warn!(err = ?Report::new(err), "Failed to deserialize response");

                    None
                }
            },
            Err(err) => {
                warn!(err = ?Report::new(err), "Failed to respond");

                None
            }
        };

        let allow_custom_skins = match component.guild_id {
            Some(guild_id) => {
                Context::guild_config()
                    .peek(guild_id, |config| config.allow_custom_skins.unwrap_or(true))
                    .await
            }
            None => true,
        };

        let skin = settings.skin(allow_custom_skins);

        debug!(
            score_id = self.score_id,
            discord = owner.get(),
            "Commissioning render"
        );

        let render_fut = Context::ordr()
            .client()
            .render_with_replay_file(&replay, RENDERER_NAME, &skin.skin)
            .options(settings.options());

        let render = match render_fut.await {
            Ok(render) => render,
            Err(err) => {
                let (content, err) = match ordr_error_content(&err) {
                    Some(content) => (content, None),
                    None => (ORDR_ISSUE.to_owned(), Some(err)),
                };

                let embed = EmbedBuilder::new().color_red().description(content);
                let builder = MessageBuilder::new().embed(embed);
                let _ = component.update(builder).await;

                return match err {
                    Some(err) => Err(Report::new(err).wrap_err("Failed to commission render")),
                    None => return Ok(()),
                };
            }
        };

        let orig = OwnedCommandOrigin::Interaction {
            token: token.into_owned(),
            permissions: component.permissions,
        };

        let ongoing_fut = OngoingRender::new(
            render.render_id,
            orig,
            component.guild_id,
            ProgressResponse::new(response, self.delete_updates),
            status,
            Some(self.score_id),
            owner,
            true,
        );

        tokio::spawn(ongoing_fut.await.await_render_url());

        Ok(())
    }
}

impl IActiveMessage for CachedRender {
    async fn build_page(&mut self) -> Result<BuildPage> {
        let description =
            "Do you want to save time and send the video link here or re-record this score?";

        let embed = EmbedBuilder::new()
            .title("This score has already been recorded")
            .description(description);

        Ok(BuildPage::new(embed, false))
    }

    fn build_components(&self) -> Vec<Component> {
        if self.done {
            return Vec::new();
        }

        let send_link = Button {
            custom_id: Some("send_link".to_owned()),
            disabled: false,
            emoji: None,
            label: Some("Send link".to_owned()),
            style: ButtonStyle::Success,
            url: None,
            sku_id: None,
        };

        let render_anyway = Button {
            custom_id: Some("render_anyway".to_owned()),
            disabled: false,
            emoji: None,
            label: Some("Render anyways".to_owned()),
            style: ButtonStyle::Danger,
            url: None,
            sku_id: None,
        };

        let components = vec![
            Component::Button(send_link),
            Component::Button(render_anyway),
        ];

        vec![Component::ActionRow(ActionRow { components })]
    }

    async fn handle_component(&mut self, component: &mut InteractionComponent) -> ComponentResult {
        let res = match component.data.custom_id.as_str() {
            "send_link" => self.send_link(component).await,
            "render_anyway" => self.render_anyway(component).await,
            other => Err(eyre!("Unknown cached render component `{other}`")),
        };

        match res {
            Ok(_) => ComponentResult::Ignore,
            Err(err) => ComponentResult::Err(err),
        }
    }

    async fn on_timeout(&mut self, response: ActiveResponse) -> Result<()> {
        if self.done {
            return Ok(());
        }

        let mut video_url = mem::take(&mut self.video_url).into_string();
        let _ = write!(video_url, " <@{}>", self.msg_owner);

        let builder = MessageBuilder::new()
            .content(video_url)
            .embed(None)
            .components(Vec::new());

        response
            .update(builder)
            .wrap_err("Lacking permissions to handle cached render timeout")?
            .await
            .wrap_err("Failed to callback component")?;

        Ok(())
    }
}
