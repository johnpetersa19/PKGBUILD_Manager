//! Shared UI widgets, progress pulse timer, and Git/SSH helpers for `aur_push_gui`.

use adw::prelude::*;
use gtk::{glib, Label, ProgressBar};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

// ── StepRow ───────────────────────────────────────────────────────────────────

#[derive(Clone)]
pub struct StepRow {
    pub row: adw::ActionRow,
    spinner: adw::Spinner,
    icon: Label,
}

impl StepRow {
    pub fn new(title: &str) -> Self {
        let builder =
            crate::gui_blueprint::builder(include_str!(concat!(env!("OUT_DIR"), "/step-row.ui")));
        let row: adw::ActionRow = crate::gui_blueprint::object(&builder, "step_row");
        let spinner: adw::Spinner = crate::gui_blueprint::object(&builder, "step_spinner");
        let icon: Label = crate::gui_blueprint::object(&builder, "step_icon");
        row.set_title(title);
        StepRow { row, spinner, icon }
    }

    pub fn set_running(&self) {
        self.row.remove_css_class("step-ok");
        self.row.remove_css_class("step-error");
        self.row.add_css_class("step-running");
        self.icon.set_visible(false);
        self.spinner.set_visible(true);
        self.row.set_subtitle("");
    }

    pub fn set_ok(&self) {
        self.spinner.set_visible(false);
        self.row.remove_css_class("step-running");
        self.row.remove_css_class("step-error");
        self.row.add_css_class("step-ok");
        self.icon.set_label("✓");
        self.icon.remove_css_class("icon-waiting");
        self.icon.remove_css_class("icon-error");
        self.icon.add_css_class("icon-ok");
        self.icon.set_visible(true);
    }

    pub fn set_err(&self, detail: &str) {
        self.spinner.set_visible(false);
        self.row.remove_css_class("step-running");
        self.row.remove_css_class("step-ok");
        self.row.add_css_class("step-error");
        self.icon.set_label("✗");
        self.icon.remove_css_class("icon-waiting");
        self.icon.remove_css_class("icon-ok");
        self.icon.add_css_class("icon-error");
        self.icon.set_visible(true);
        if !detail.is_empty() {
            self.row.set_subtitle(detail);
        }
    }

    #[allow(dead_code)]
    pub fn reset(&self) {
        self.spinner.set_visible(false);
        self.row.remove_css_class("step-running");
        self.row.remove_css_class("step-ok");
        self.row.remove_css_class("step-error");
        self.row.set_subtitle("");
        self.icon.set_label("○");
        self.icon.remove_css_class("icon-ok");
        self.icon.remove_css_class("icon-error");
        self.icon.add_css_class("icon-waiting");
        self.icon.set_visible(true);
    }
}

// ── ProgressPulse ─────────────────────────────────────────────────────────────

/// Drives smooth indeterminate `GtkProgressBar::pulse()` animations via a
/// GLib main-loop timer while background work is in flight.
#[derive(Clone)]
pub struct ProgressPulse {
    active: Rc<Cell<bool>>,
    source: Rc<RefCell<Option<glib::SourceId>>>,
}

impl ProgressPulse {
    pub fn new() -> Self {
        Self {
            active: Rc::new(Cell::new(false)),
            source: Rc::new(RefCell::new(None)),
        }
    }

    pub fn start(&self, bar: &ProgressBar) {
        self.stop();
        self.active.set(true);
        bar.pulse();
        let active = self.active.clone();
        let id = glib::timeout_add_local(
            Duration::from_millis(80),
            glib::clone!(
                #[weak] bar,
                #[upgrade_or] glib::ControlFlow::Break,
                move || {
                    if !active.get() {
                        return glib::ControlFlow::Break;
                    }
                    bar.pulse();
                    glib::ControlFlow::Continue
                }
            ),
        );
        *self.source.borrow_mut() = Some(id);
    }

    pub fn stop(&self) {
        self.active.set(false);
        if let Some(id) = self.source.borrow_mut().take() {
            id.remove();
        }
    }
}

// ── Git / Auth Helpers ────────────────────────────────────────────────────────

pub fn detect_branch(path: &str) -> String {
    crate::host::command("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(path)
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "main".to_string())
}

pub fn list_branches(path: &str) -> Vec<String> {
    crate::host::command("git")
        .args(["branch", "--format=%(refname:short)"])
        .current_dir(path)
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| {
            s.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

#[allow(dead_code)]
pub fn list_tags(path: &str) -> Vec<String> {
    crate::host::command("git")
        .args(["tag", "--sort=-creatordate"])
        .current_dir(path)
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| {
            s.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub fn detect_remote(path: &str) -> String {
    let origin = crate::host::command("git")
        .args(["remote", "get-url", "origin"])
        .current_dir(path)
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    if let Some(url) = origin {
        return url;
    }

    crate::host::command("git")
        .args(["remote", "-v"])
        .current_dir(path)
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| {
            s.lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .map(str::to_string)
        })
        .unwrap_or_default()
}

#[allow(dead_code)]
pub fn detect_auth_method(path: &str) -> &'static str {
    let url = crate::host::command("git")
        .args(["remote", "get-url", "origin"])
        .current_dir(path)
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .unwrap_or_default();
    let url = url.trim();
    if url.starts_with("ssh://")
        || url.starts_with("git@")
        || url.starts_with("aur@")
        || (url.contains('@') && !url.starts_with("http"))
    {
        "SSH"
    } else {
        "HTTPS"
    }
}

#[allow(dead_code)]
pub fn check_auth_ready(path: &str, auth_method: &str) -> bool {
    if auth_method == "SSH" {
        crate::host::command("ssh-add")
            .arg("-l")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    } else {
        let local_helper = crate::host::command("git")
            .args(["config", "--local", "credential.helper"])
            .current_dir(path)
            .output()
            .map(|o| o.status.success() && !o.stdout.is_empty())
            .unwrap_or(false);

        if local_helper {
            return true;
        }

        crate::host::command("git")
            .args(["config", "--global", "credential.helper"])
            .output()
            .map(|o| o.status.success() && !o.stdout.is_empty())
            .unwrap_or(false)
    }
}
