//! 視窗的根：本機資料夾模式與連線模式二擇一（DSK-20、E23）。兩者的設定分開記。

use std::path::PathBuf;

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::config::{Config, REMOTE};
use crate::remote::RemoteWorkspace;
use crate::workspace::Workspace;

/// 目前模式的畫面要求換到另一種模式（呼叫端已先保住未儲存的內容）
pub struct SwitchMode;

enum Mode {
    Local(Entity<Workspace>),
    Remote(Entity<RemoteWorkspace>),
}

pub struct Shell {
    mode: Mode,
    config_path: Option<PathBuf>,
    drafts: Option<PathBuf>,
    subscription: Option<Subscription>,
}

impl Shell {
    pub fn new(
        argument: Option<PathBuf>,
        config_path: Option<PathBuf>,
        drafts: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let config = config_path.as_deref().map(Config::load).unwrap_or_default();
        if cx.try_global::<crate::theme::AppThemePref>().is_none() {
            crate::theme::apply_theme(config.theme, Some(window), cx);
        }
        // 命令列給了檔案或資料夾就一定用本機模式
        let remote = argument.is_none() && config.mode.as_deref() == Some(REMOTE);
        let (mode, subscription) = Self::build(
            remote,
            argument,
            config_path.clone(),
            drafts.clone(),
            window,
            cx,
        );
        Self {
            mode,
            config_path,
            drafts,
            subscription: Some(subscription),
        }
    }

    fn build(
        remote: bool,
        argument: Option<PathBuf>,
        config_path: Option<PathBuf>,
        drafts: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Mode, Subscription) {
        // 連線模式一定要有地方放草稿
        if remote && let Some(drafts) = drafts.clone() {
            let view = cx.new(|cx| RemoteWorkspace::new(None, config_path, drafts, window, cx));
            let subscription = cx.subscribe_in(&view, window, |this, _, _: &SwitchMode, w, cx| {
                this.switch(false, w, cx);
            });
            (Mode::Remote(view), subscription)
        } else {
            let view = cx.new(|cx| Workspace::new(argument, config_path, drafts, window, cx));
            let subscription = cx.subscribe_in(&view, window, |this, _, _: &SwitchMode, w, cx| {
                this.switch(true, w, cx);
            });
            (Mode::Local(view), subscription)
        }
    }

    fn switch(&mut self, remote: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = &self.config_path {
            let mut config = Config::load(path);
            config.mode = remote.then(|| REMOTE.to_owned());
            let _ = config.save(path);
        }
        let (mode, subscription) = Self::build(
            remote,
            None,
            self.config_path.clone(),
            self.drafts.clone(),
            window,
            cx,
        );
        self.mode = mode;
        self.subscription = Some(subscription);
        cx.notify();
    }
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().map(|this| match &self.mode {
            Mode::Local(view) => this.child(view.clone()),
            Mode::Remote(view) => this.child(view.clone()),
        })
    }
}
