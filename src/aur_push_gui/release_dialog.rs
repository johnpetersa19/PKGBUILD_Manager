/* release_dialog.rs — ReleaseWindow
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 *
 * Dedicated window for Push, Tag management and Release publishing.
 * Supports: GitHub, GitLab, Codeberg, Generic Git.
 * Auto-detects the platform from `git remote get-url origin`.
 *
 * Design: identical CSS/widget style as aur_dialog.rs.
 *
 * Pages (Stack):
 *   1. push     — commit message + branch picker
 *   2. tags     — create/push annotated tags, list existing tags
 *   3. release  — select tag, title, release notes, attachments, publish
 */

use crate::shared::{
    detect_branch, detect_remote, list_branches, list_tags, ProgressPulse, StepRow,
};
use crate::win_state::{load as load_win_size, save as save_win_size};
use adw::prelude::*;
use adw::{ApplicationWindow, StatusPage};
use gettextrs::gettext;
use gtk::{
    glib, glib::clone, Align, Box as GBox, Button, CssProvider, Label, Orientation, PolicyType,
    Popover, ProgressBar, Revealer, ScrolledWindow, Stack, StackTransitionType, TextView, WrapMode,
};
use std::cell::RefCell;
use std::io::{BufRead, BufReader};
use std::process::Stdio;
use std::rc::Rc;

// ── Platform ──────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Platform {
    GitHub,
    GitLab,
    Codeberg,
    Generic,
}

impl Platform {
    pub fn detect(path: &str) -> Self {
        let url = detect_remote(path);
        if url.contains("github.com") {
            return Platform::GitHub;
        }
        if url.contains("gitlab.com") {
            return Platform::GitLab;
        }
        if url.contains("codeberg.org") {
            return Platform::Codeberg;
        }
        Platform::Generic
    }

    fn label(self) -> &'static str {
        match self {
            Platform::GitHub => "GitHub",
            Platform::GitLab => "GitLab",
            Platform::Codeberg => "Codeberg",
            Platform::Generic => "Git",
        }
    }

    fn badge_class(self) -> &'static str {
        match self {
            Platform::GitHub => "mode-badge-git",
            Platform::GitLab => "mode-badge-gitlab",
            Platform::Codeberg => "mode-badge-codeberg",
            Platform::Generic => "mode-badge-generic",
        }
    }

    /// Returns true if a dedicated Release CLI/API is available.
    fn supports_releases(self) -> bool {
        !matches!(self, Platform::Generic)
    }
}

// ── CSS (same design as aur_dialog.rs + release-specific extras) ──────────────

const CSS: &str = "
/* ── Step rows ── */
.step-running { background-color: alpha(@accent_bg_color, 0.12); transition: background-color 300ms ease; }
.step-ok      { background-color: alpha(@success_bg_color, 0.10); transition: background-color 300ms ease; }
.step-error   { background-color: alpha(@error_bg_color, 0.18);  transition: background-color 300ms ease; }
.icon-ok      { color: @success_color; font-size: 17px; font-weight: bold; }
.icon-error   { color: @error_color;   font-size: 17px; font-weight: bold; }
.icon-waiting { color: alpha(@window_fg_color, 0.25); font-size: 15px; }

/* ── Error box ── */
.error-box  { border-radius: 10px; background-color: alpha(@error_bg_color, 0.12); border: 1px solid alpha(@error_color, 0.30); padding: 10px 14px; }
.error-title { font-size: 13px; font-weight: bold; color: @error_color; margin-bottom: 4px; }
.error-body text { font-family: monospace; font-size: 13px; line-height: 1.55; color: @error_color; }

/* ── Progress ── */
.progress-bar-box { margin-top: 0; margin-bottom: 0; }
.stage-caption    { color: alpha(@window_fg_color, 0.65); font-size: 12px; font-weight: 600; margin-bottom: 6px; }

/* ── Badges ── */
.mode-badge-git      { background-color: alpha(@warning_bg_color, 0.15); color: @warning_color;  border-radius: 6px; font-size: 11px; font-weight: 700; padding: 2px 8px; }
.mode-badge-gitlab   { background-color: alpha(@orange_5, 0.18);          color: #fc6d26;          border-radius: 6px; font-size: 11px; font-weight: 700; padding: 2px 8px; }
.mode-badge-codeberg { background-color: alpha(@blue_5, 0.15);             color: #2185d0;          border-radius: 6px; font-size: 11px; font-weight: 700; padding: 2px 8px; }
.mode-badge-generic  { background-color: alpha(@window_fg_color, 0.08);    color: @window_fg_color; border-radius: 6px; font-size: 11px; font-weight: 700; padding: 2px 8px; }

/* ── Branch picker ── */
.branch-item         { padding: 6px 12px; border-radius: 6px; }
.branch-item:hover   { background-color: alpha(@accent_bg_color, 0.12); }
.branch-item-current { font-weight: 700; color: @accent_color; }

/* ── Tag list ── */
.tag-row       { padding: 6px 10px; border-radius: 6px; }
.tag-row:hover { background-color: alpha(@accent_bg_color, 0.10); }
.tag-name      { font-family: monospace; font-size: 13px; font-weight: 600; }
.tag-hint      { font-size: 11px; color: alpha(@window_fg_color, 0.50); }

/* ── Release notes editor ── */
.notes-view text {
    font-family: monospace;
    font-size: 13px;
    line-height: 1.6;
    padding: 8px;
}
.notes-frame {
    border-radius: 8px;
    border: 1px solid alpha(@window_fg_color, 0.12);
}

/* ── Attachment rows ── */
.attach-row      { padding: 4px 8px; }
.attach-filename { font-family: monospace; font-size: 12px; }

/* ── Nav sidebar tabs ── */
.nav-tab {
    border-radius: 8px;
    padding: 8px 12px;
    font-size: 13px;
    font-weight: 500;
}
.nav-tab-active {
    background-color: alpha(@accent_bg_color, 0.15);
    color: @accent_color;
    font-weight: 700;
}
";

// ── Worker messages ───────────────────────────────────────────────────────────

#[derive(Debug)]
enum Msg {
    Step {
        key: String,
        state: StepState,
        detail: String,
    },
    Log(String),
    Done(bool),
}

#[derive(Debug, PartialEq)]
enum StepState {
    Start,
    Ok,
    Error,
}

// ── Progress panel (reused across the 3 pages) ────────────────────────────────

#[derive(Clone)]
struct ProgressPanel {
    root: GBox,
    caption: Label,
    bar: ProgressBar,
    steps_group: adw::PreferencesGroup,
    error_revealer: Revealer,
    error_view: TextView,
    status_revealer: Revealer,
    status_page: StatusPage,
    run_btn: Button,
    back_btn: Button,
    pulse: ProgressPulse,
}

#[allow(dead_code)]
impl ProgressPanel {
    fn new(run_label: &str) -> Self {
        let builder = crate::gui_blueprint::builder(include_str!(concat!(
            env!("OUT_DIR"),
            "/progress-panel.ui"
        )));
        let root = crate::gui_blueprint::object(&builder, "progress_panel");
        let caption = crate::gui_blueprint::object(&builder, "panel_caption");
        let bar = crate::gui_blueprint::object(&builder, "panel_progress");
        let steps_group: adw::PreferencesGroup =
            crate::gui_blueprint::object(&builder, "panel_steps");
        let error_revealer: Revealer =
            crate::gui_blueprint::object(&builder, "panel_errors_revealer");
        let error_view = crate::gui_blueprint::object(&builder, "panel_error_view");
        let status_revealer: Revealer =
            crate::gui_blueprint::object(&builder, "panel_status_revealer");
        let status_page = crate::gui_blueprint::object(&builder, "panel_status");
        let back_btn: Button = crate::gui_blueprint::object(&builder, "panel_back");
        let run_btn: Button = crate::gui_blueprint::object(&builder, "panel_run");
        steps_group.set_title(&gettext("Steps"));
        let error_title: Label = crate::gui_blueprint::object(&builder, "panel_error_title");
        error_title.set_label(&gettext("⚠️ Errors found"));
        back_btn.set_label(&gettext("Back"));
        run_btn.set_label(run_label);

        ProgressPanel {
            root,
            caption,
            bar,
            steps_group,
            error_revealer,
            error_view,
            status_revealer,
            status_page,
            run_btn,
            back_btn,
            pulse: ProgressPulse::new(),
        }
    }

    fn reset(&self) {
        self.error_view.buffer().set_text("");
        self.error_revealer.set_reveal_child(false);
        self.status_revealer.set_reveal_child(false);
        self.bar.set_fraction(0.0);
        self.pulse.start(&self.bar);
        self.run_btn.set_sensitive(false);
        self.back_btn.set_sensitive(false);
    }

    fn finish(&self, ok: bool, success_title: &str) {
        self.pulse.stop();
        self.run_btn.set_sensitive(true);
        self.back_btn.set_sensitive(true);
        if ok {
            self.bar.set_fraction(1.0);
            self.run_btn.set_label(&gettext("Run again"));
            self.status_page
                .set_icon_name(Some("object-select-symbolic"));
            self.status_page.set_title(success_title);
            self.status_page.remove_css_class("error");
            self.status_revealer.set_reveal_child(true);
        } else {
            self.bar.set_fraction(0.0);
            self.run_btn.set_label(&gettext("Try again"));
            self.status_page
                .set_icon_name(Some("dialog-error-symbolic"));
            self.status_page.set_title(&gettext("Process failed"));
            self.status_page.add_css_class("error");
            self.status_revealer.set_reveal_child(true);
        }
    }

    fn append_log(&self, line: &str) {
        let buf = self.error_view.buffer();
        let mut end = buf.end_iter();
        buf.insert(&mut end, &format!("{line}\n"));
        self.error_revealer.set_reveal_child(true);
    }
}

// ── Public window ─────────────────────────────────────────────────────────────

pub struct ReleaseWindow;

impl ReleaseWindow {
    pub fn new(app: &adw::Application, target: String) -> ApplicationWindow {
        // CSS
        let provider = CssProvider::new();
        provider.load_from_string(CSS);
        gtk::style_context_add_provider_for_display(
            &gtk::gdk::Display::default().unwrap(),
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );

        let platform = Platform::detect(&target);
        let win_title = match platform {
            Platform::GitHub => gettext("Push · Tags · Releases — GitHub"),
            Platform::GitLab => gettext("Push · Tags · Releases — GitLab"),
            Platform::Codeberg => gettext("Push · Tags · Releases — Codeberg"),
            Platform::Generic => gettext("Push · Tags — Git Remote"),
        };

        let (saved_w, saved_h) = load_win_size("release-window", 680, 740);
        let builder =
            crate::gui_blueprint::builder(include_str!(concat!(env!("OUT_DIR"), "/release.ui")));
        let win: ApplicationWindow = crate::gui_blueprint::object(&builder, "release_window");
        let root: GBox = crate::gui_blueprint::object(&builder, "release_root");
        let title_lbl: Label = crate::gui_blueprint::object(&builder, "release_title");
        let path_lbl: Label = crate::gui_blueprint::object(&builder, "release_path");
        let badge: Label = crate::gui_blueprint::object(&builder, "release_badge");
        let nav_box: GBox = crate::gui_blueprint::object(&builder, "release_nav");
        let content_stack: Stack = crate::gui_blueprint::object(&builder, "release_stack");
        win.set_application(Some(app));
        win.set_title(Some(&win_title));
        win.set_default_size(saved_w, saved_h);
        title_lbl.set_label(&win_title);
        path_lbl.set_label(&target);
        badge.set_label(platform.label());
        badge.add_css_class(platform.badge_class());
        win.connect_close_request(clone!(
            #[weak]
            win,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_| {
                save_win_size("release-window", win.width(), win.height());
                glib::Propagation::Proceed
            }
        ));

        // Nav tab helper
        let make_nav_btn = |icon: &str, label_text: &str, page: &str, stack: Stack| {
            let btn_box = GBox::builder()
                .orientation(Orientation::Horizontal)
                .spacing(8)
                .halign(Align::Start)
                .build();
            let ic = gtk::Image::builder().icon_name(icon).pixel_size(16).build();
            let lb = Label::builder().label(label_text).build();
            btn_box.append(&ic);
            btn_box.append(&lb);
            let btn = Button::builder()
                .child(&btn_box)
                .css_classes(vec!["nav-tab".to_string(), "flat".to_string()])
                .build();
            let page_name = page.to_string();
            btn.connect_clicked(move |_| {
                stack.set_visible_child_name(&page_name);
            });
            btn
        };

        let push_nav = make_nav_btn(
            "mail-send-symbolic",
            &gettext("Push"),
            "push",
            content_stack.clone(),
        );
        let tags_nav = make_nav_btn(
            "bookmark-new-symbolic",
            &gettext("Tags"),
            "tags",
            content_stack.clone(),
        );
        nav_box.append(&push_nav);
        nav_box.append(&tags_nav);

        // Release tab only for platforms that support it
        let _release_nav_opt = if platform.supports_releases() {
            let rb = make_nav_btn(
                "software-update-available-symbolic",
                &gettext("Release"),
                "release",
                content_stack.clone(),
            );
            nav_box.append(&rb);
            Some(rb)
        } else {
            None
        };

        // ═══════════════════════════════════════════════════════════════════════
        // PAGE 1 — PUSH
        // ═══════════════════════════════════════════════════════════════════════
        let push_outer = Stack::builder()
            .transition_type(StackTransitionType::SlideLeftRight)
            .transition_duration(200)
            .vexpand(true)
            .hexpand(true)
            .build();

        // ── Push form ──
        let push_form_scroll = ScrolledWindow::builder()
            .hscrollbar_policy(PolicyType::Never)
            .vscrollbar_policy(PolicyType::Automatic)
            .vexpand(true)
            .build();
        let push_form = GBox::builder()
            .orientation(Orientation::Vertical)
            .spacing(14)
            .margin_top(16)
            .margin_bottom(16)
            .margin_start(14)
            .margin_end(14)
            .build();
        push_form_scroll.set_child(Some(&push_form));

        let push_cap = Label::builder()
            .label(&gettext("Step 1 of 2 — Review commit information"))
            .halign(Align::Start)
            .css_classes(vec!["stage-caption".to_string()])
            .build();
        push_form.append(&push_cap);

        let push_group = adw::PreferencesGroup::builder()
            .title(&gettext("Commit"))
            .build();

        let push_msg = adw::EntryRow::builder()
            .title(&gettext("Commit message"))
            .show_apply_button(false)
            .build();
        push_group.add(&push_msg);

        // Branch picker (populated asynchronously)
        let push_branch: Rc<adw::EntryRow> = Rc::new(
            adw::EntryRow::builder()
                .title(&gettext("Branch"))
                .show_apply_button(false)
                .build(),
        );
        let push_pop_box: GBox = {
            let branch_builder = crate::gui_blueprint::builder(include_str!(concat!(
                env!("OUT_DIR"),
                "/branch-popover.ui"
            )));
            let pop_box: GBox = crate::gui_blueprint::object(&branch_builder, "branch_list");
            let pop: Popover = crate::gui_blueprint::object(&branch_builder, "branch_popover");
            let pick: Button = crate::gui_blueprint::object(&branch_builder, "branch_button");
            pick.set_tooltip_text(Some(&gettext("Choose branch")));
            pick.connect_clicked(clone!(
                #[strong]
                pop,
                move |_| {
                    pop.popup();
                }
            ));
            push_branch.add_suffix(&pick);
            push_group.add(&*push_branch);
            pop_box
        };

        // Remote info row (shown once background git probe completes)
        let rem_row = adw::ActionRow::builder()
            .title(&gettext("Remote"))
            .activatable(false)
            .visible(false)
            .build();
        let rem_icon = gtk::Image::builder()
            .icon_name("network-server-symbolic")
            .pixel_size(16)
            .valign(Align::Center)
            .css_classes(vec!["dim-label".to_string()])
            .build();
        rem_row.add_prefix(&rem_icon);
        push_group.add(&rem_row);

        push_form.append(&push_group);

        let push_form_btns = GBox::builder()
            .orientation(Orientation::Horizontal)
            .halign(Align::End)
            .margin_top(4)
            .spacing(8)
            .build();
        let push_continue_btn = Button::builder()
            .label(&gettext("Continue to Push"))
            .css_classes(vec!["suggested-action".to_string(), "pill".to_string()])
            .build();
        push_form_btns.append(&push_continue_btn);
        push_form.append(&push_form_btns);
        push_outer.add_named(&push_form_scroll, Some("push-form"));

        // ── Push progress ──
        let push_prog_scroll = ScrolledWindow::builder()
            .hscrollbar_policy(PolicyType::Never)
            .vscrollbar_policy(PolicyType::Automatic)
            .vexpand(true)
            .build();
        let push_panel = ProgressPanel::new(&format!(
            "{} → {}",
            gettext("Commit & Push"),
            platform.label()
        ));
        push_panel
            .caption
            .set_label(&gettext("Step 2 of 2 — Sending changes to remote"));
        let push_steps = vec![
            ("git-status", StepRow::new("git status")),
            ("git-add", StepRow::new("git add .")),
            ("git-commit", StepRow::new("git commit")),
            ("git-push", StepRow::new("git push")),
        ];
        for (_, s) in &push_steps {
            push_panel.steps_group.add(&s.row);
        }
        push_prog_scroll.set_child(Some(&push_panel.root));
        push_outer.add_named(&push_prog_scroll, Some("push-prog"));
        push_outer.set_visible_child_name("push-form");
        content_stack.add_named(&push_outer, Some("push"));

        // Wire: continue
        push_continue_btn.connect_clicked(clone!(
            #[strong]
            push_outer,
            move |_| {
                push_outer.set_visible_child_name("push-prog");
            }
        ));

        // Wire: back — extract fields before clone! to avoid field-expr capture
        let push_run_btn = push_panel.run_btn.clone();
        let push_back_btn = push_panel.back_btn.clone();
        push_back_btn.connect_clicked(clone!(
            #[strong]
            push_outer,
            #[strong]
            push_run_btn,
            move |_| {
                if push_run_btn.is_sensitive() {
                    push_outer.set_visible_child_name("push-form");
                }
            }
        ));

        // Wire: run push
        let push_running = Rc::new(RefCell::new(false));
        let push_done_st = Rc::new(RefCell::new(0u32));
        let push_steps_rc = Rc::new(push_steps);
        let (push_tx, push_rx) = async_channel::unbounded::<Msg>();
        {
            let total = 4.0_f64;
            let push_panel_run = push_panel.clone();

            push_panel.run_btn.connect_clicked(clone!(
                #[strong]
                push_running,
                #[strong]
                push_steps_rc,
                #[strong]
                push_panel_run,
                #[strong]
                push_done_st,
                #[strong]
                push_msg,
                #[strong]
                push_branch,
                #[strong]
                target,
                move |_| {
                    if *push_running.borrow() {
                        return;
                    }
                    *push_running.borrow_mut() = true;
                    *push_done_st.borrow_mut() = 0;
                    for (_, s) in push_steps_rc.iter() {
                        s.reset();
                    }
                    push_panel_run.reset();

                    let msg = push_msg.text().to_string();
                    let br = push_branch.text().to_string();
                    let path = target.clone();
                    let tx = push_tx.clone();
                    std::thread::spawn(move || {
                        run_push_worker(
                            &path,
                            if msg.is_empty() { None } else { Some(msg) },
                            if br.is_empty() { None } else { Some(br) },
                            tx,
                        );
                    });
                }
            ));

            let push_panel_msg = push_panel.clone();
            glib::spawn_future_local(clone!(
                #[strong]
                push_running,
                #[strong]
                push_steps_rc,
                #[strong]
                push_panel_msg,
                #[strong]
                push_done_st,
                async move {
                    while let Ok(msg) = push_rx.recv().await {
                        handle_msg(
                            msg,
                            &push_steps_rc,
                            &push_running,
                            &push_done_st,
                            total,
                            &push_panel_msg,
                            &gettext("Pushed successfully!"),
                        );
                    }
                }
            ));
        }

        // ═══════════════════════════════════════════════════════════════════════
        // PAGE 2 — TAGS
        // ═══════════════════════════════════════════════════════════════════════
        let tags_outer = Stack::builder()
            .transition_type(StackTransitionType::SlideLeftRight)
            .transition_duration(200)
            .vexpand(true)
            .hexpand(true)
            .build();

        // ── Tags form ──
        let tags_form_scroll = ScrolledWindow::builder()
            .hscrollbar_policy(PolicyType::Never)
            .vscrollbar_policy(PolicyType::Automatic)
            .vexpand(true)
            .build();
        let tags_form = GBox::builder()
            .orientation(Orientation::Vertical)
            .spacing(14)
            .margin_top(16)
            .margin_bottom(16)
            .margin_start(14)
            .margin_end(14)
            .build();
        tags_form_scroll.set_child(Some(&tags_form));

        let tags_cap = Label::builder()
            .label(&gettext("Step 1 of 2 — Create and push an annotated tag"))
            .halign(Align::Start)
            .css_classes(vec!["stage-caption".to_string()])
            .build();
        tags_form.append(&tags_cap);

        // New tag fields
        let new_tag_group = adw::PreferencesGroup::builder()
            .title(&gettext("New Tag"))
            .build();

        let tag_name_row = adw::EntryRow::builder()
            .title(&gettext("Tag name  (e.g. v1.0.0)"))
            .show_apply_button(false)
            .build();
        new_tag_group.add(&tag_name_row);

        let tag_msg_row = adw::EntryRow::builder()
            .title(&gettext("Tag message  (e.g. Version 1.0.0)"))
            .show_apply_button(false)
            .build();
        new_tag_group.add(&tag_msg_row);

        // Push style switcher via ComboRow
        let push_style_row = adw::ComboRow::builder()
            .title(&gettext("Push style"))
            .build();
        let push_style_options = [
            gettext("Push this tag only  (git push origin <tag>)"),
            gettext("Push all tags       (git push --tags)"),
        ];
        let push_style_refs: Vec<&str> = push_style_options.iter().map(String::as_str).collect();
        let push_style_model = gtk::StringList::new(&push_style_refs);
        push_style_row.set_model(Some(&push_style_model));
        push_style_row.set_selected(0);
        new_tag_group.add(&push_style_row);
        tags_form.append(&new_tag_group);

        // Existing tags list (populated asynchronously)
        let exist_group = adw::PreferencesGroup::builder()
            .title(&gettext("Existing Tags — click to prefill"))
            .visible(false)
            .build();
        tags_form.append(&exist_group);

        let tags_form_btns = GBox::builder()
            .orientation(Orientation::Horizontal)
            .halign(Align::End)
            .margin_top(4)
            .spacing(8)
            .build();
        let tags_continue_btn = Button::builder()
            .label(&gettext("Continue to Tag Push"))
            .css_classes(vec!["suggested-action".to_string(), "pill".to_string()])
            .build();
        tags_form_btns.append(&tags_continue_btn);
        tags_form.append(&tags_form_btns);
        tags_outer.add_named(&tags_form_scroll, Some("tags-form"));

        // ── Tags progress ──
        let tags_prog_scroll = ScrolledWindow::builder()
            .hscrollbar_policy(PolicyType::Never)
            .vscrollbar_policy(PolicyType::Automatic)
            .vexpand(true)
            .build();
        let tags_panel = ProgressPanel::new(&gettext("Create & Push Tag"));
        tags_panel
            .caption
            .set_label(&gettext("Step 2 of 2 — Creating and pushing tag"));
        let tag_steps = vec![
            ("git-tag", StepRow::new("git tag -a")),
            ("git-push-tag", StepRow::new("git push origin <tag>")),
        ];
        for (_, s) in &tag_steps {
            tags_panel.steps_group.add(&s.row);
        }
        tags_prog_scroll.set_child(Some(&tags_panel.root));
        tags_outer.add_named(&tags_prog_scroll, Some("tags-prog"));
        tags_outer.set_visible_child_name("tags-form");
        content_stack.add_named(&tags_outer, Some("tags"));

        tags_continue_btn.connect_clicked(clone!(
            #[strong]
            tags_outer,
            move |_| {
                tags_outer.set_visible_child_name("tags-prog");
            }
        ));

        let tags_run_btn = tags_panel.run_btn.clone();
        let tags_back_btn = tags_panel.back_btn.clone();
        tags_back_btn.connect_clicked(clone!(
            #[strong]
            tags_outer,
            #[strong]
            tags_run_btn,
            move |_| if tags_run_btn.is_sensitive() {
                tags_outer.set_visible_child_name("tags-form");
            }
        ));

        let tags_running = Rc::new(RefCell::new(false));
        let tags_done_st = Rc::new(RefCell::new(0u32));
        let tag_steps_rc = Rc::new(tag_steps);
        let (tags_tx, tags_rx) = async_channel::unbounded::<Msg>();
        {
            let total = 2.0_f64;
            let tags_panel_run = tags_panel.clone();

            tags_panel.run_btn.connect_clicked(clone!(
                #[strong]
                tags_running,
                #[strong]
                tag_steps_rc,
                #[strong]
                tags_panel_run,
                #[strong]
                tags_done_st,
                #[strong]
                tag_name_row,
                #[strong]
                tag_msg_row,
                #[strong]
                push_style_row,
                #[strong]
                target,
                move |_| {
                    if *tags_running.borrow() {
                        return;
                    }
                    *tags_running.borrow_mut() = true;
                    *tags_done_st.borrow_mut() = 0;
                    for (_, s) in tag_steps_rc.iter() {
                        s.reset();
                    }
                    tags_panel_run.reset();

                    let name = tag_name_row.text().to_string();
                    let tmsg = tag_msg_row.text().to_string();
                    let style = push_style_row.selected();
                    let path = target.clone();
                    let tx = tags_tx.clone();
                    std::thread::spawn(move || {
                        run_tag_worker(&path, name, tmsg, style == 1, tx);
                    });
                }
            ));

            let tags_panel_msg = tags_panel.clone();
            glib::spawn_future_local(clone!(
                #[strong]
                tags_running,
                #[strong]
                tag_steps_rc,
                #[strong]
                tags_panel_msg,
                #[strong]
                tags_done_st,
                async move {
                    while let Ok(msg) = tags_rx.recv().await {
                        handle_msg(
                            msg,
                            &tag_steps_rc,
                            &tags_running,
                            &tags_done_st,
                            total,
                            &tags_panel_msg,
                            &gettext("Tag created and pushed!"),
                        );
                    }
                }
            ));
        }

        // ═══════════════════════════════════════════════════════════════════════
        // PAGE 3 — RELEASE  (GitHub / GitLab / Codeberg only)
        // ═══════════════════════════════════════════════════════════════════════
        let mut rel_init_widgets: Option<(
            Rc<RefCell<Vec<String>>>,
            adw::ComboRow,
            Rc<adw::EntryRow>,
            GBox,
        )> = None;

        if platform.supports_releases() {
            let rel_outer = Stack::builder()
                .transition_type(StackTransitionType::SlideLeftRight)
                .transition_duration(200)
                .vexpand(true)
                .hexpand(true)
                .build();

            // ── Release form ──
            let rel_form_scroll = ScrolledWindow::builder()
                .hscrollbar_policy(PolicyType::Never)
                .vscrollbar_policy(PolicyType::Automatic)
                .vexpand(true)
                .build();
            let rel_form = GBox::builder()
                .orientation(Orientation::Vertical)
                .spacing(14)
                .margin_top(16)
                .margin_bottom(16)
                .margin_start(14)
                .margin_end(14)
                .build();
            rel_form_scroll.set_child(Some(&rel_form));

            let rel_cap = Label::builder()
                .label(&gettext("Step 1 of 2 — Fill release information"))
                .halign(Align::Start)
                .css_classes(vec!["stage-caption".to_string()])
                .build();
            rel_form.append(&rel_cap);

            let rel_group = adw::PreferencesGroup::builder()
                .title(&gettext("Release"))
                .build();

            let rel_tag_row = adw::ComboRow::builder()
                .title(&gettext("Tag"))
                .subtitle(&gettext("Select an existing tag or type below"))
                .build();
            let all_tags: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
            rel_group.add(&rel_tag_row);

            let rel_tag_entry = adw::EntryRow::builder()
                .title(&gettext("Or type a new tag  (e.g. v1.0.0)"))
                .show_apply_button(false)
                .build();
            rel_group.add(&rel_tag_entry);

            let rel_branch_entry: Rc<adw::EntryRow> = Rc::new(
                adw::EntryRow::builder()
                    .title(&gettext("Target branch"))
                    .show_apply_button(false)
                    .build(),
            );
            let rel_pop_box: GBox = {
                let branch_builder = crate::gui_blueprint::builder(include_str!(concat!(
                    env!("OUT_DIR"),
                    "/branch-popover.ui"
                )));
                let pop_box: GBox = crate::gui_blueprint::object(&branch_builder, "branch_list");
                let pop: Popover = crate::gui_blueprint::object(&branch_builder, "branch_popover");
                let pick: Button = crate::gui_blueprint::object(&branch_builder, "branch_button");
                pick.set_tooltip_text(Some(&gettext("Choose branch")));
                pick.connect_clicked(clone!(
                    #[strong]
                    pop,
                    move |_| {
                        pop.popup();
                    }
                ));
                rel_branch_entry.add_suffix(&pick);
                rel_group.add(&*rel_branch_entry);
                pop_box
            };
            rel_init_widgets = Some((
                all_tags.clone(),
                rel_tag_row.clone(),
                rel_branch_entry.clone(),
                rel_pop_box.clone(),
            ));

            let rel_title_row = adw::EntryRow::builder()
                .title(&gettext("Release title  (e.g. PKGBUILD Manager 1.0.0)"))
                .show_apply_button(false)
                .build();
            rel_group.add(&rel_title_row);
            rel_form.append(&rel_group);

            let notes_group = adw::PreferencesGroup::builder()
                .title(&gettext("Release Notes (Markdown)"))
                .build();
            let notes_frame = gtk::Frame::builder()
                .css_classes(vec!["notes-frame".to_string()])
                .build();
            let notes_scroll = ScrolledWindow::builder()
                .hscrollbar_policy(PolicyType::Never)
                .vscrollbar_policy(PolicyType::Automatic)
                .min_content_height(160)
                .propagate_natural_height(true)
                .build();
            let notes_view = TextView::builder()
                .wrap_mode(WrapMode::Word)
                .accepts_tab(true)
                .monospace(true)
                .left_margin(8)
                .right_margin(8)
                .top_margin(8)
                .bottom_margin(8)
                .css_classes(vec!["notes-view".to_string()])
                .build();
            notes_view
                .buffer()
                .set_text("## Added\n\n- \n\n## Fixed\n\n- \n\n## Changed\n\n- ");
            notes_scroll.set_child(Some(&notes_view));
            notes_frame.set_child(Some(&notes_scroll));
            let notes_wrap = GBox::builder()
                .orientation(Orientation::Vertical)
                .margin_top(4)
                .margin_bottom(4)
                .margin_start(4)
                .margin_end(4)
                .build();
            notes_wrap.append(&notes_frame);
            notes_group.add(&notes_wrap);
            rel_form.append(&notes_group);

            let attach_group = adw::PreferencesGroup::builder()
                .title(&gettext("Attachments (optional)"))
                .build();
            let attachments: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));

            let add_file_btn = Button::builder()
                .icon_name("list-add-symbolic")
                .tooltip_text(&gettext("Add attachment"))
                .valign(Align::Center)
                .css_classes(vec!["flat".to_string()])
                .build();
            attach_group.set_header_suffix(Some(&add_file_btn));

            let attach_list_box = GBox::builder()
                .orientation(Orientation::Vertical)
                .spacing(4)
                .build();
            attach_group.add(&attach_list_box);
            rel_form.append(&attach_group);

            add_file_btn.connect_clicked(clone!(
                #[strong]
                attachments,
                #[strong]
                attach_list_box,
                #[strong]
                win,
                move |_| {
                    let chooser_builder = crate::gui_blueprint::builder(include_str!(concat!(
                        env!("OUT_DIR"),
                        "/attachment-chooser.ui"
                    )));
                    let chooser: gtk::FileDialog =
                        crate::gui_blueprint::object(&chooser_builder, "attachment_chooser");
                    chooser.open(
                        Some(&win),
                        None::<&gtk::gio::Cancellable>,
                        clone!(
                            #[strong]
                            attachments,
                            #[strong]
                            attach_list_box,
                            move |result| {
                                if let Ok(file) = result {
                                    if let Some(path) = file.path() {
                                        let path_str = path.to_string_lossy().to_string();
                                        attachments.borrow_mut().push(path_str.clone());
                                        let row_box = GBox::builder()
                                            .orientation(Orientation::Horizontal)
                                            .spacing(8)
                                            .css_classes(vec!["attach-row".to_string()])
                                            .build();
                                        let fname = path
                                            .file_name()
                                            .map(|n| n.to_string_lossy().to_string())
                                            .unwrap_or(path_str.clone());
                                        let flbl = Label::builder()
                                            .label(&fname)
                                            .hexpand(true)
                                            .halign(Align::Start)
                                            .css_classes(vec!["attach-filename".to_string()])
                                            .build();
                                        let rem_btn = Button::builder()
                                            .icon_name("list-remove-symbolic")
                                            .css_classes(vec!["flat".to_string()])
                                            .build();
                                        let row_box_c = row_box.clone();
                                        let ps = path_str.clone();
                                        let att_c = attachments.clone();
                                        rem_btn.connect_clicked(move |_| {
                                            att_c.borrow_mut().retain(|p| p != &ps);
                                            if let Some(parent) = row_box_c.parent() {
                                                if let Some(b) = parent.downcast_ref::<GBox>() {
                                                    b.remove(&row_box_c);
                                                }
                                            }
                                        });
                                        row_box.append(&flbl);
                                        row_box.append(&rem_btn);
                                        attach_list_box.append(&row_box);
                                    }
                                }
                            }
                        ),
                    );
                }
            ));

            let rel_form_btns = GBox::builder()
                .orientation(Orientation::Horizontal)
                .halign(Align::End)
                .margin_top(4)
                .spacing(8)
                .build();
            let rel_continue_btn = Button::builder()
                .label(&gettext("Continue to Publish"))
                .css_classes(vec!["suggested-action".to_string(), "pill".to_string()])
                .build();
            rel_form_btns.append(&rel_continue_btn);
            rel_form.append(&rel_form_btns);
            rel_outer.add_named(&rel_form_scroll, Some("rel-form"));

            // ── Release progress ──
            let rel_prog_scroll = ScrolledWindow::builder()
                .hscrollbar_policy(PolicyType::Never)
                .vscrollbar_policy(PolicyType::Automatic)
                .vexpand(true)
                .build();
            let rel_caption = match platform {
                Platform::GitHub => gettext("Step 2 of 2 — Publishing release via GitHub CLI"),
                Platform::GitLab => gettext("Step 2 of 2 — Publishing release via GitLab CLI"),
                Platform::Codeberg => gettext("Step 2 of 2 — Publishing release via Codeberg API"),
                Platform::Generic => String::new(),
            };
            let rel_run_label = match platform {
                Platform::GitHub => gettext("Publish Release → GitHub"),
                Platform::GitLab => gettext("Publish Release → GitLab"),
                Platform::Codeberg => gettext("Publish Release → Codeberg"),
                Platform::Generic => gettext("Publish Release"),
            };
            let rel_panel = ProgressPanel::new(&rel_run_label);
            rel_panel.caption.set_label(&rel_caption);

            let rel_steps: Vec<(&'static str, StepRow)> = match platform {
                Platform::GitHub => vec![
                    ("create-release", StepRow::new("gh release create")),
                    ("upload-assets", StepRow::new(&gettext("Upload assets"))),
                ],
                Platform::GitLab => vec![
                    ("create-release", StepRow::new("glab release create")),
                    ("upload-assets", StepRow::new(&gettext("Upload assets"))),
                ],
                Platform::Codeberg => vec![
                    ("create-release", StepRow::new("curl: POST /releases")),
                    ("upload-assets", StepRow::new("curl: POST /assets")),
                ],
                Platform::Generic => vec![],
            };
            for (_, s) in &rel_steps {
                rel_panel.steps_group.add(&s.row);
            }
            rel_prog_scroll.set_child(Some(&rel_panel.root));
            rel_outer.add_named(&rel_prog_scroll, Some("rel-prog"));
            rel_outer.set_visible_child_name("rel-form");
            content_stack.add_named(&rel_outer, Some("release"));

            rel_continue_btn.connect_clicked(clone!(
                #[strong]
                rel_outer,
                move |_| {
                    rel_outer.set_visible_child_name("rel-prog");
                }
            ));

            let rel_run_btn = rel_panel.run_btn.clone();
            let rel_back_btn = rel_panel.back_btn.clone();
            rel_back_btn.connect_clicked(clone!(
                #[strong]
                rel_outer,
                #[strong]
                rel_run_btn,
                move |_| if rel_run_btn.is_sensitive() {
                    rel_outer.set_visible_child_name("rel-form");
                }
            ));

            let rel_running = Rc::new(RefCell::new(false));
            let rel_done_st = Rc::new(RefCell::new(0u32));
            let rel_steps_rc = Rc::new(rel_steps);
            let (rel_tx, rel_rx) = async_channel::unbounded::<Msg>();
            let total_rel = match platform {
                Platform::GitHub | Platform::GitLab | Platform::Codeberg => 2.0,
                _ => 0.0,
            };

            let rel_panel_run = rel_panel.clone();

            rel_panel.run_btn.connect_clicked(clone!(
                #[strong]
                rel_running,
                #[strong]
                rel_steps_rc,
                #[strong]
                rel_panel_run,
                #[strong]
                rel_done_st,
                #[strong]
                rel_tag_row,
                #[strong]
                rel_tag_entry,
                #[strong]
                rel_title_row,
                #[strong]
                notes_view,
                #[strong]
                attachments,
                #[strong]
                rel_branch_entry,
                #[strong]
                target,
                move |_| {
                    if *rel_running.borrow() {
                        return;
                    }
                    *rel_running.borrow_mut() = true;
                    *rel_done_st.borrow_mut() = 0;
                    for (_, s) in rel_steps_rc.iter() {
                        s.reset();
                    }
                    rel_panel_run.reset();

                    let tag_manual = rel_tag_entry.text().to_string();
                    let tag = if !tag_manual.is_empty() {
                        tag_manual
                    } else {
                        let idx = rel_tag_row.selected() as usize;
                        all_tags.borrow().get(idx).cloned().unwrap_or_default()
                    };
                    let title = rel_title_row.text().to_string();
                    let buf = notes_view.buffer();
                    let notes = buf
                        .text(&buf.start_iter(), &buf.end_iter(), false)
                        .to_string();
                    let branch = rel_branch_entry.text().to_string();
                    let files = attachments.borrow().clone();
                    let path = target.clone();
                    let tx = rel_tx.clone();

                    std::thread::spawn(move || {
                        run_release_worker(platform, &path, tag, title, notes, branch, files, tx);
                    });
                }
            ));

            let rel_panel_msg = rel_panel.clone();
            glib::spawn_future_local(clone!(
                #[strong]
                rel_running,
                #[strong]
                rel_steps_rc,
                #[strong]
                rel_panel_msg,
                #[strong]
                rel_done_st,
                async move {
                    while let Ok(msg) = rel_rx.recv().await {
                        handle_msg(
                            msg,
                            &rel_steps_rc,
                            &rel_running,
                            &rel_done_st,
                            total_rel,
                            &rel_panel_msg,
                            &gettext("Release published!"),
                        );
                    }
                }
            ));
        }

        // ── Async Git metadata probe (remote, branches, tags) ─────────────────
        let (git_tx, git_rx) =
            async_channel::bounded::<(String, String, Vec<String>, Vec<String>)>(1);
        let git_target = target.clone();
        std::thread::spawn(move || {
            let remote_url = detect_remote(&git_target);
            let cur_branch = detect_branch(&git_target);
            let branches = list_branches(&git_target);
            let tags = list_tags(&git_target);
            let _ = git_tx.send_blocking((remote_url, cur_branch, branches, tags));
        });

        let populate_branch_popover =
            |pop_box: &GBox, entry: &Rc<adw::EntryRow>, branches: &[String], cur: &str| {
                for b in branches {
                    let is_cur = b == cur;
                    let pb = Button::builder()
                        .label(b)
                        .has_frame(false)
                        .css_classes(if is_cur {
                            vec!["branch-item".to_string(), "branch-item-current".to_string()]
                        } else {
                            vec!["branch-item".to_string()]
                        })
                        .build();
                    let bn = b.clone();
                    let ec = entry.clone();
                    pb.connect_clicked(move |_| {
                        ec.set_text(&bn);
                    });
                    pop_box.append(&pb);
                }
            };

        let push_branch_init = push_branch.clone();
        let tag_name_init = tag_name_row.clone();
        glib::spawn_future_local(clone!(
            #[weak]
            rem_row,
            #[weak]
            exist_group,
            async move {
                let Ok((remote_url, cur_branch, branches, tags)) = git_rx.recv().await else {
                    return;
                };

                if push_branch_init.text().is_empty() {
                    push_branch_init.set_text(&cur_branch);
                }
                populate_branch_popover(&push_pop_box, &push_branch_init, &branches, &cur_branch);

                if !remote_url.is_empty() {
                    rem_row.set_subtitle(&remote_url);
                    rem_row.set_visible(true);
                }

                if !tags.is_empty() {
                    for t in &tags {
                        let trow = adw::ActionRow::builder()
                            .title(t)
                            .activatable(true)
                            .css_classes(vec!["tag-row".to_string()])
                            .build();
                        let tag_name_c = tag_name_init.clone();
                        let tv = t.clone();
                        trow.connect_activated(move |_| {
                            tag_name_c.set_text(&tv);
                        });
                        exist_group.add(&trow);
                    }
                    exist_group.set_visible(true);
                }

                if let Some((all_tags_rc, rel_tag_row, rel_branch_entry, rel_pop_box)) =
                    rel_init_widgets
                {
                    if rel_branch_entry.text().is_empty() {
                        rel_branch_entry.set_text(&cur_branch);
                    }
                    populate_branch_popover(&rel_pop_box, &rel_branch_entry, &branches, &cur_branch);

                    let tag_strings: Vec<&str> = tags.iter().map(String::as_str).collect();
                    let tag_model = gtk::StringList::new(&tag_strings);
                    rel_tag_row.set_model(Some(&tag_model));
                    if !tags.is_empty() {
                        rel_tag_row.set_selected(0);
                    }
                    *all_tags_rc.borrow_mut() = tags;
                }
            }
        ));

        // ── Default page ──────────────────────────────────────────────────────
        content_stack.set_visible_child_name("push");

        win.set_content(Some(&root));
        win
    }
}

// ── Message handler (shared) ──────────────────────────────────────────────────

fn handle_msg(
    msg: Msg,
    steps: &[(&'static str, StepRow)],
    running: &Rc<RefCell<bool>>,
    done_count: &Rc<RefCell<u32>>,
    total: f64,
    panel: &ProgressPanel,
    success_msg: &str,
) {
    match msg {
        Msg::Log(line) => {
            let clean = line.trim();
            if !clean.is_empty() {
                panel.append_log(clean);
            }
        }
        Msg::Step { key, state, detail } => {
            for (k, step) in steps.iter() {
                if *k == key {
                    match state {
                        StepState::Start => {
                            step.set_running();
                            panel.pulse.start(&panel.bar);
                        }
                        StepState::Ok => {
                            panel.pulse.stop();
                            step.set_ok();
                            *done_count.borrow_mut() += 1;
                            panel
                                .bar
                                .set_fraction((*done_count.borrow() as f64 / total).min(1.0));
                        }
                        StepState::Error => {
                            panel.pulse.stop();
                            step.set_err(&detail);
                        }
                    }
                    break;
                }
            }
        }
        Msg::Done(ok) => {
            *running.borrow_mut() = false;
            panel.finish(ok, success_msg);
        }
    }
}

// ── Workers ───────────────────────────────────────────────────────────────────

fn git_run(target: &str, args: &[&str], tx: &async_channel::Sender<Msg>) -> bool {
    let mut child = match crate::host::command("git")
        .args(args)
        .current_dir(target)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            let _ = tx.send_blocking(Msg::Log(format!("git {}: {e}", args.join(" "))));
            return false;
        }
    };
    if let Some(stderr) = child.stderr.take() {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            let _ = tx.send_blocking(Msg::Log(line));
        }
    }
    child.wait().map(|s| s.success()).unwrap_or(false)
}

macro_rules! step {
    (start $tx:expr, $k:expr) => {
        let _ = $tx.send_blocking(Msg::Step {
            key: $k.to_string(),
            state: StepState::Start,
            detail: String::new(),
        });
    };
    (ok $tx:expr, $k:expr) => {
        let _ = $tx.send_blocking(Msg::Step {
            key: $k.to_string(),
            state: StepState::Ok,
            detail: String::new(),
        });
    };
    (err $tx:expr, $k:expr, $d:expr) => {
        let _ = $tx.send_blocking(Msg::Step {
            key: $k.to_string(),
            state: StepState::Error,
            detail: $d.to_string(),
        });
    };
}

fn run_push_worker(
    target: &str,
    message: Option<String>,
    branch: Option<String>,
    tx: async_channel::Sender<Msg>,
) {
    let br = branch.unwrap_or_else(|| detect_branch(target));
    let cm = message
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| gettext("Update"));

    step!(start tx, "git-status");
    git_run(target, &["status", "--short"], &tx);
    step!(ok tx, "git-status");

    step!(start tx, "git-add");
    if !git_run(target, &["add", "."], &tx) {
        step!(err tx, "git-add", gettext("git add failed"));
        let _ = tx.send_blocking(Msg::Done(false));
        return;
    }
    step!(ok tx, "git-add");

    step!(start tx, "git-commit");
    if !git_run(target, &["commit", "-m", &cm], &tx) {
        step!(err tx, "git-commit", gettext("nothing to commit?"));
        let _ = tx.send_blocking(Msg::Done(false));
        return;
    }
    step!(ok tx, "git-commit");

    step!(start tx, "git-push");
    if !git_run(target, &["push", "origin", &br], &tx) {
        step!(err tx, "git-push", format!("git push origin {br}: {}", gettext("failed")));
        let _ = tx.send_blocking(Msg::Done(false));
        return;
    }
    step!(ok tx, "git-push");
    let _ = tx.send_blocking(Msg::Done(true));
}

fn run_tag_worker(
    target: &str,
    name: String,
    msg: String,
    push_all: bool,
    tx: async_channel::Sender<Msg>,
) {
    let tag_name = if name.starts_with('v') {
        name.clone()
    } else {
        format!("v{name}")
    };
    let tag_msg = if msg.is_empty() {
        format!("{} {}", gettext("Version"), name.trim_start_matches('v'))
    } else {
        msg
    };

    step!(start tx, "git-tag");
    if !git_run(target, &["tag", "-a", &tag_name, "-m", &tag_msg], &tx) {
        step!(err tx, "git-tag", gettext("git tag failed"));
        let _ = tx.send_blocking(Msg::Done(false));
        return;
    }
    step!(ok tx, "git-tag");

    step!(start tx, "git-push-tag");
    let push_ok = if push_all {
        git_run(target, &["push", "--tags"], &tx)
    } else {
        git_run(target, &["push", "origin", &tag_name], &tx)
    };
    if !push_ok {
        step!(err tx, "git-push-tag", gettext("git push tag failed"));
        let _ = tx.send_blocking(Msg::Done(false));
        return;
    }
    step!(ok tx, "git-push-tag");
    let _ = tx.send_blocking(Msg::Done(true));
}

fn run_release_worker(
    platform: Platform,
    target: &str,
    tag: String,
    title: String,
    notes: String,
    branch: String,
    attachments: Vec<String>,
    tx: async_channel::Sender<Msg>,
) {
    if tag.is_empty() {
        let _ = tx.send_blocking(Msg::Log(gettext("Tag is required to publish a release.")));
        let _ = tx.send_blocking(Msg::Done(false));
        return;
    }
    let tag_name = if tag.starts_with('v') {
        tag.clone()
    } else {
        format!("v{tag}")
    };
    let rel_title = if title.is_empty() {
        tag_name.clone()
    } else {
        title
    };

    step!(start tx, "create-release");

    let ok = match platform {
        Platform::GitHub => {
            let mut args: Vec<String> = vec![
                "release".into(),
                "create".into(),
                tag_name.clone(),
                "--title".into(),
                rel_title.clone(),
                "--notes".into(),
                notes.clone(),
                "--target".into(),
                branch.clone(),
            ];
            for f in &attachments {
                args.push(f.clone());
            }
            let args_ref: Vec<&str> = args.iter().map(String::as_str).collect();
            run_cli("gh", &args_ref, target, &tx)
        }
        Platform::GitLab => {
            let mut args: Vec<String> = vec![
                "release".into(),
                "create".into(),
                tag_name.clone(),
                "--name".into(),
                rel_title.clone(),
                "--notes".into(),
                notes.clone(),
                "--ref".into(),
                branch.clone(),
            ];
            for f in &attachments {
                args.push("--assets-links".into());
                args.push(f.clone());
            }
            let args_ref: Vec<&str> = args.iter().map(String::as_str).collect();
            run_cli("glab", &args_ref, target, &tx)
        }
        Platform::Codeberg => {
            if let Ok(token) = std::env::var("CODEBERG_TOKEN").map(|t| t.trim().to_string()) {
                if token.is_empty() {
                    let _ = tx.send_blocking(Msg::Log(gettext(
                        "CODEBERG_TOKEN environment variable is not set.",
                    )));
                    false
                } else {
                    let remote = detect_remote(target);
                    let (owner, repo) = parse_owner_repo(&remote);
                    if owner.is_empty() || repo.is_empty() {
                        let _ = tx.send_blocking(Msg::Log(gettext(
                            "Could not parse owner/repo from remote URL.",
                        )));
                        false
                    } else {
                        let api_url = format!(
                            "https://codeberg.org/api/v1/repos/{}/{}/releases",
                            owner, repo
                        );
                        let body = serde_json::json!({
                            "tag_name":         tag_name,
                            "name":             rel_title,
                            "body":             notes,
                            "target_commitish": branch,
                            "draft":            false,
                            "prerelease":       false,
                        })
                        .to_string();
                        // Pass Authorization via stdin (`-K -`) so the token is never
                        // exposed in `/proc/<pid>/cmdline`.
                        let escaped_token = token.replace('\\', "\\\\").replace('"', "\\\"");
                        let curl_cfg =
                            format!("header = \"Authorization: token {escaped_token}\"\n");
                        let curl_args = [
                            "-sS",
                            "-f",
                            "-o",
                            "/dev/null",
                            "-K",
                            "-",
                            "-X",
                            "POST",
                            "-H",
                            "Content-Type: application/json",
                            "-d",
                            &body,
                            &api_url,
                        ];
                        run_cli_with_stdin(
                            "curl",
                            &curl_args,
                            Some(curl_cfg.as_bytes()),
                            target,
                            &tx,
                        )
                    }
                }
            } else {
                let _ = tx.send_blocking(Msg::Log(gettext(
                    "CODEBERG_TOKEN environment variable is not set.",
                )));
                false
            }
        }
        Platform::Generic => true,
    };

    if !ok {
        step!(err tx, "create-release", gettext("Release creation failed"));
        let _ = tx.send_blocking(Msg::Done(false));
        return;
    }
    step!(ok tx, "create-release");

    if !attachments.is_empty() && matches!(platform, Platform::Codeberg) {
        step!(start tx, "upload-assets");
        let _ = tx.send_blocking(Msg::Log(gettext(
            "Note: asset upload for Codeberg requires the CODEBERG_TOKEN environment variable and a release ID. Assets must be uploaded manually through the web interface or a dedicated upload step.",
        )));
        step!(ok tx, "upload-assets");
    } else if !attachments.is_empty() {
        step!(start tx, "upload-assets");
        step!(ok tx, "upload-assets");
    }

    let _ = tx.send_blocking(Msg::Done(true));
}

fn run_cli(cmd: &str, args: &[&str], cwd: &str, tx: &async_channel::Sender<Msg>) -> bool {
    run_cli_with_stdin(cmd, args, None, cwd, tx)
}

fn run_cli_with_stdin(
    cmd: &str,
    args: &[&str],
    stdin_data: Option<&[u8]>,
    cwd: &str,
    tx: &async_channel::Sender<Msg>,
) -> bool {
    use std::io::Write;

    let mut command = crate::host::command(cmd);
    command
        .args(args)
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if stdin_data.is_some() {
        command.stdin(Stdio::piped());
    }

    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => {
            let message = gettext(
                "{command} was not found or failed to start: {error}\nMake sure '{command}' is installed.",
            )
            .replace("{command}", cmd)
            .replace("{error}", &e.to_string());
            let _ = tx.send_blocking(Msg::Log(message));
            return false;
        }
    };

    if let Some(data) = stdin_data {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(data);
        }
    }

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    std::thread::scope(|s| {
        if let Some(stderr) = stderr {
            s.spawn(|| {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    let _ = tx.send_blocking(Msg::Log(line));
                }
            });
        }
        if let Some(stdout) = stdout {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let _ = tx.send_blocking(Msg::Log(line));
            }
        }
    });

    child.wait().map(|s| s.success()).unwrap_or(false)
}

fn parse_owner_repo(url: &str) -> (String, String) {
    let path = if let Some(rest) = url.strip_prefix("git@") {
        rest.splitn(2, ':').nth(1).unwrap_or("").to_string()
    } else {
        url.trim_start_matches("https://")
            .trim_start_matches("http://")
            .splitn(2, '/')
            .nth(1)
            .unwrap_or("")
            .to_string()
    };
    let path = path.trim_end_matches(".git");
    let mut parts = path.splitn(2, '/');
    let owner = parts.next().unwrap_or("").to_string();
    let repo = parts.next().unwrap_or("").to_string();
    (owner, repo)
}
