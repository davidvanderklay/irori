//! `SteamStore` integration for macOS Windows Steam bottles: public control
//! methods (detect, open, shut down, create managed prefix) and launch/link
//! routing helpers.

use std::sync::atomic::Ordering;

use anyhow::{Context as _, Result};
use irori_core::process::CommandSpec;
use irori_core::{ClientAction, InstallPlatform, MacSteamBottleConfig, OpContext};

use super::DetectedBottle;
use crate::{SteamStore, client};

impl SteamStore {
    /// Configured and enabled macOS Windows Steam bottle (active on macOS, or
    /// in offline unit tests that explicitly configure one).
    pub fn active_mac_bottle_config(&self) -> Option<MacSteamBottleConfig> {
        if !(cfg!(target_os = "macos") || cfg!(test)) {
            return None;
        }
        super::active_bottle_config(&(self.settings)())
    }

    /// Auto-detect existing macOS Windows Steam bottles (CrossOver, Whisky,
    /// and Irori-managed `<prefixes>/Steam`) off the UI/async worker thread.
    pub async fn detect_mac_bottles(&self) -> Vec<DetectedBottle> {
        let app = (self.settings)();
        tokio::task::spawn_blocking(move || super::detect_bottles(&app))
            .await
            .unwrap_or_default()
    }

    /// Open the Windows Steam client inside the configured macOS Steam bottle.
    pub async fn open_mac_bottle_steam(&self) -> Result<()> {
        let app = (self.settings)();
        let cfg = self
            .active_mac_bottle_config()
            .context("No Windows Steam bottle is configured")?;
        let runtime = super::select_runtime_for_bottle(&app, &cfg)?;
        let cmd = super::open_steam_command(&cfg, &app, &runtime)?;
        self.opener
            .open(&cmd)
            .await
            .context("Windows Steam in the bottle did not open")
    }

    /// Politely shut down ONLY the Windows Steam instance inside the configured
    /// macOS bottle without affecting native macOS Steam.
    pub async fn shutdown_mac_bottle_steam(&self) -> Result<()> {
        let app = (self.settings)();
        let cfg = self
            .active_mac_bottle_config()
            .context("No Windows Steam bottle is configured")?;
        super::shutdown_bottle_steam(&cfg, &app).await
    }

    /// Explicitly download `SteamSetup.exe` and install Windows Steam into a
    /// managed `<prefixes>/Steam` prefix using the best available macOS runtime.
    pub async fn create_managed_mac_bottle(&self, ctx: &OpContext) -> Result<MacSteamBottleConfig> {
        let app = (self.settings)();
        super::create_managed_bottle(&app, None, ctx).await
    }

    /// Prepare the active bottle account (when needed) and build the launch
    /// commands for a game installed inside the configured Windows Steam bottle.
    pub(crate) async fn prepare_bottle_launch_commands(
        &self,
        app_name: &str,
        args: &[String],
    ) -> Result<Vec<CommandSpec>> {
        let app_settings = (self.settings)();
        let cfg = self.active_mac_bottle_config().context(
            "This game is installed in a Windows Steam bottle that is no longer configured.",
        )?;
        if self.account_slots.read().len() > 1
            && matches!(self.opener, client::Opener::System)
            && let Some(target_slot) = self.resolve_launch_account(app_name)
        {
            let other_running = self.active_watches.load(Ordering::SeqCst) > 0;
            super::prepare_bottle_account_for_launch(
                &cfg,
                &app_settings,
                &target_slot.session.steamid,
                other_running,
            )
            .await?;
        }
        client::bottle_launch_commands(&cfg, &app_settings, app_name, args)
    }

    /// Route a `steam://` client action through the configured Windows Steam
    /// bottle when the game is installed there or is a Windows-only install on
    /// macOS. Returns `Ok(true)` if handled by the bottle.
    pub(crate) async fn try_bottle_client_action(
        &self,
        app_name: &str,
        action: ClientAction,
        url: &str,
    ) -> Result<bool> {
        let in_bottle = self.library.read().bottle_apps.contains(app_name);
        let windows_only_install = action == ClientAction::Install
            && !self.library.read().manifests.contains_key(app_name)
            && self.details.lock().get(app_name).is_some_and(|d| {
                d.supported_platforms.contains(&InstallPlatform::Windows)
                    && !d.supported_platforms.contains(&InstallPlatform::Mac)
            });
        if (in_bottle || windows_only_install)
            && let Some(cfg) = self.active_mac_bottle_config()
        {
            let app_settings = (self.settings)();
            let commands = client::bottle_link_commands(&cfg, &app_settings, url)?;
            self.opener
                .hand_over(commands)
                .await
                .context("Windows Steam in the bottle didn't open")?;
            return Ok(true);
        }
        Ok(false)
    }
}
