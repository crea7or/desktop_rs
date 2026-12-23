//! Desktop's welcome flow: the Start step (sign in to GitHub.com or skip) and Configure
//! Git, which saves the global author identity. Ported from `app/src/ui/welcome`.

use super::*;
use crate::motion::{self, AnimationExt as _, Motion};
use desktop_core::{GitHubService, GitHubSignIn};

const DOT_COM: &str = "https://github.com";

/// The welcome flow's own state: a GitHub.com sign-in in progress and Configure Git's save.
#[derive(Default)]
pub(super) struct Welcome {
    /// The device sign-in GitHub started, with the code the user enters in the browser.
    sign_in: Option<(Arc<dyn GitHubService>, GitHubSignIn)>,
    task: Option<CancelToken>,
    pub(super) error: Option<String>,
    /// The global identity as Configure Git read it, so only a change is saved.
    saved: Option<(String, String)>,
    saving: bool,
    /// The flow is over and its halves are sliding out of the window.
    exiting: bool,
}

/// Desktop's `#welcome.exiting`.
const EXIT: Motion = Motion::new(250, motion::EASE_IN_OUT);

impl Welcome {
    fn cancel(&mut self) {
        if let Some(task) = self.task.take() {
            task.cancel();
        }
        if let Some((service, sign_in)) = self.sign_in.take() {
            service.cancel_sign_in(sign_in.id);
        }
    }
}

impl Shell {
    pub(super) fn welcome_step(
        &mut self,
        next: Onboarding,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.welcome.exiting {
            return;
        }
        self.welcome.cancel();
        self.welcome.error = None;
        if next == Onboarding::Ready && !cx.reduce_motion() {
            self.welcome.exiting = true;
            let exit = cx.background_executor().timer(EXIT.total());
            cx.spawn_in(window, async move |shell, cx| {
                exit.await;
                let _ = shell.update_in(cx, |shell, window, cx| shell.leave_welcome(window, cx));
            })
            .detach();
            cx.notify();
            return;
        }
        if next == Onboarding::Ready {
            self.leave_welcome(window, cx);
            return;
        }
        self.change_step(next, window, cx);
    }

    fn leave_welcome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.welcome.exiting = false;
        for field in &self.onboarding_identity {
            field.update(cx, |field, cx| field.set_value("", window, cx));
        }
        self.welcome.saved = None;
        self.change_step(Onboarding::Ready, window, cx);
    }

    /// Configure Git starts from the global identity, as Desktop's does.
    pub(super) fn read_global_identity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.onboarding != Onboarding::Identity || self.welcome.saved.is_some() {
            return;
        }
        self.welcome.saved = Some(Default::default());
        let service = self.services.repositories.service.clone();
        let work =
            cx.background_spawn(async move { service.global_identity(&CancelToken::default()) });
        cx.spawn_in(window, async move |shell, cx| {
            let Ok(identity) = work.await else {
                return;
            };
            let _ = shell.update_in(cx, |shell, window, cx| {
                if shell.settings.onboarding != Onboarding::Identity {
                    return;
                }
                for (field, value) in shell
                    .onboarding_identity
                    .iter()
                    .zip([&identity.0, &identity.1])
                {
                    if field.read(cx).value().is_empty() {
                        field.update(cx, |field, cx| field.set_value(value.clone(), window, cx));
                    }
                }
                shell.welcome.saved = Some(identity);
                cx.notify();
            });
        })
        .detach();
    }

    fn welcome_sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(service) = self.services.github.clone() else {
            return;
        };
        self.welcome.cancel();
        self.welcome.error = None;
        let cancel = CancelToken::default();
        self.welcome.task = Some(cancel.clone());
        let begin = service.clone();
        let read = cancel.clone();
        let started = cx.background_spawn(async move { begin.begin_sign_in(DOT_COM, &read) });
        cx.spawn_in(window, async move |shell, cx| {
            let sign_in = match started.await {
                Ok(sign_in) => sign_in,
                Err(error) => {
                    let _ = shell.update(cx, |shell, cx| {
                        if !cancel.is_cancelled() {
                            shell.welcome.task = None;
                            shell.welcome.error = Some(error);
                            cx.notify();
                        }
                    });
                    return;
                }
            };
            let id = sign_in.id;
            let shown = shell.update(cx, |shell, cx| {
                if cancel.is_cancelled() {
                    return false;
                }
                cx.open_url(&sign_in.verification);
                shell.welcome.sign_in = Some((service.clone(), sign_in));
                cx.notify();
                true
            });
            if !matches!(shown, Ok(true)) {
                service.cancel_sign_in(id);
                return;
            }
            let poll = service.clone();
            let read = cancel.clone();
            let result = cx
                .background_spawn(async move { poll.finish_sign_in(id, &read) })
                .await;
            let _ = shell.update_in(cx, |shell, window, cx| {
                if cancel.is_cancelled() {
                    return;
                }
                shell.welcome.task = None;
                shell.welcome.sign_in = None;
                match result {
                    Ok(_) => shell.welcome_step(Onboarding::Identity, window, cx),
                    Err(error) => shell.welcome.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Finish saves the global identity when it changed, then leaves the welcome flow.
    pub(super) fn finish_welcome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.welcome.saving {
            return;
        }
        let name = self.onboarding_identity[0]
            .read(cx)
            .value()
            .trim()
            .to_owned();
        let email = self.onboarding_identity[1]
            .read(cx)
            .value()
            .trim()
            .to_owned();
        let unchanged = self
            .welcome
            .saved
            .as_ref()
            .is_some_and(|(saved_name, saved_email)| *saved_name == name && *saved_email == email);
        if unchanged || (name.is_empty() && email.is_empty()) {
            self.welcome_step(Onboarding::Ready, window, cx);
            return;
        }
        self.welcome.saving = true;
        self.welcome.error = None;
        let service = self.services.repositories.service.clone();
        let work = cx.background_spawn(async move {
            service.set_global_identity(&name, &email, &CancelToken::default())
        });
        cx.spawn_in(window, async move |shell, cx| {
            let result = work.await;
            let _ = shell.update_in(cx, |shell, window, cx| {
                shell.welcome.saving = false;
                match result {
                    Ok(()) => shell.welcome_step(Onboarding::Ready, window, cx),
                    Err(error) => shell.welcome.error = Some(error.message),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn welcome(&self, colors: Palette, cx: &Context<Self>) -> gpui::AnyElement {
        let exiting = self.welcome.exiting;
        let usable = self.overlay.is_none() && !self.quitting && !exiting;
        // Moves one half of the window out to its side.
        let slide = move |half: gpui::Div, id: &'static str, direction: f32| {
            if !exiting {
                return half.into_any_element();
            }
            half.with_animation(id, gpui::Animation::new(EXIT.total()), move |half, done| {
                let out = EXIT.at(EXIT.total().mul_f32(done));
                half.left(gpui::relative(direction * out))
            })
            .into_any_element()
        };
        let (heading, content) = match self.settings.onboarding {
            Onboarding::Ready => return div().into_any_element(),
            Onboarding::Identity => ("Configure Git", self.configure_git(usable, colors, cx)),
            // Terms and Privacy were steps of the port's earlier flow; Desktop starts here.
            Onboarding::Welcome | Onboarding::Terms | Onboarding::Privacy => (
                "Welcome to Desktop Native",
                self.welcome_start(usable, colors, cx),
            ),
        };
        // Desktop's welcome layout: content and two small illustrations on the left, the
        // large illustration on a dark panel to the right.
        div()
            .id("onboarding")
            .size_full()
            .overflow_hidden()
            .flex()
            .child(slide(
                div()
                    .relative()
                    .w(gpui::relative(0.6))
                    .h_full()
                    .flex()
                    .items_center()
                    .p(px(40.))
                    .child(
                        gpui::img(crate::illustrations::welcome_left_top())
                            .absolute()
                            .right(px(80.))
                            .top(px(40.))
                            .w(gpui::relative(0.2))
                            .h(gpui::relative(0.25))
                            .object_fit(gpui::ObjectFit::Contain),
                    )
                    .child(
                        gpui::img(crate::illustrations::welcome_left_bottom())
                            .absolute()
                            .right(px(10.))
                            .bottom(px(10.))
                            .w(gpui::relative(0.4))
                            .h(gpui::relative(0.4))
                            .object_fit(gpui::ObjectFit::Contain),
                    )
                    .child(
                        div()
                            .max_w(px(500.))
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(px(20.))
                            .child(
                                div()
                                    .id("step-heading")
                                    .role(Role::Heading)
                                    .aria_level(1)
                                    .text_size(px(28.))
                                    .font_weight(gpui::FontWeight::LIGHT)
                                    .child(text!(heading)),
                            )
                            .child(content),
                    ),
                "welcome-left-exit",
                -1.,
            ))
            .child(slide(
                div()
                    .relative()
                    .flex_1()
                    .h_full()
                    .overflow_hidden()
                    .pt(px(40.))
                    .pl(px(40.))
                    .bg(gpui::rgb(0x28373b))
                    .child(
                        gpui::img(crate::illustrations::welcome_right())
                            .size_full()
                            .object_fit(gpui::ObjectFit::Cover),
                    ),
                "welcome-right-exit",
                1.,
            ))
            .into_any_element()
    }

    fn welcome_error(&self, colors: Palette) -> Option<gpui::Div> {
        self.welcome
            .error
            .as_ref()
            .map(|error| {
                div()
                    .id("welcome-error")
                    .role(Role::Alert)
                    .text_color(colors.alert)
                    .child(text!(error.clone()))
            })
            .map(|error| div().child(error))
    }

    /// Desktop's Start step: sign in to GitHub.com or GitHub Enterprise, or skip.
    fn welcome_start(&self, usable: bool, colors: Palette, cx: &Context<Self>) -> gpui::Div {
        let link = |id: &'static str, label: &'static str, url: &'static str| {
            crate::controls::link_button(id, label, usable, colors, move |_, _, cx| {
                cx.open_url(url)
            })
        };
        let signing_in = self.welcome.task.is_some();
        let available = self
            .services
            .github
            .as_ref()
            .is_some_and(|service| service.sign_in_available(DOT_COM));
        let description = match &self.welcome.sign_in {
            Some((_, sign_in)) => format!(
                "Enter the code {} on the page that opened in your browser. Desktop Native continues once you've signed in.",
                sign_in.code
            ),
            None if signing_in => "Opening GitHub.com in your browser…".to_owned(),
            None => "Desktop Native is a seamless way to contribute to projects on GitHub and GitHub Enterprise. Sign in below to get started with your existing projects.".to_owned(),
        };
        let sign_in = crate::controls::primary_button(
            "welcome-sign-in",
            "Sign in to GitHub.com",
            usable && available && !signing_in,
            colors,
            cx.listener(|this, _, window, cx| this.welcome_sign_in(window, cx)),
        )
        .gap(px(6.))
        .child(
            crate::controls::octicon(crate::controls::Octicon::LINK_EXTERNAL, colors.button_text)
                .size(px(14.)),
        );
        let second = if signing_in {
            button(
                "welcome-cancel-sign-in",
                "Cancel",
                usable,
                colors,
                cx.listener(|this, _, _, cx| {
                    this.welcome.cancel();
                    cx.notify();
                }),
            )
        } else {
            // Enterprise sign-in isn't ported yet; Desktop's button is shown, disabled.
            button(
                "welcome-enterprise",
                "Sign in to GitHub Enterprise",
                false,
                colors,
                |_, _, _| {},
            )
        };
        let muted = |id: &'static str, message: &'static str| {
            div()
                .text_color(colors.muted)
                .child(text!(id = id, message))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(
                div()
                    .id("start-description")
                    .text_color(colors.muted)
                    .child(text!(description)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(sign_in)
                    .child(second),
            )
            .children(self.welcome_error(colors))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_1()
                            .child(muted("new-to-github", "New to GitHub?"))
                            .child(link(
                                "create-account",
                                "Create your free account.",
                                "https://github.com/join",
                            )),
                    )
                    .child(crate::controls::link_button(
                        "welcome-skip",
                        "Skip this step",
                        usable,
                        colors,
                        cx.listener(|this, _, window, cx| {
                            this.welcome_step(Onboarding::Identity, window, cx)
                        }),
                    )),
            )
            .child(
                div()
                    .pt(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_1()
                            .child(muted(
                                "terms-text",
                                "By creating an account, you agree to the",
                            ))
                            .child(link(
                                "terms",
                                "Terms of Service.",
                                "https://github.com/site/terms",
                            ))
                            .child(muted(
                                "privacy-text",
                                "For more information about GitHub's privacy practices, see the",
                            ))
                            .child(link(
                                "privacy",
                                "GitHub Privacy Statement.",
                                "https://github.com/site/privacy",
                            )),
                    )
                    .child(muted(
                        "metrics-text",
                        "Desktop Native sends no usage metrics.",
                    )),
            )
    }

    /// Desktop's Configure Git step: the global name and email, with a commit preview.
    fn configure_git(&self, usable: bool, colors: Palette, cx: &Context<Self>) -> gpui::Div {
        let name = self.onboarding_identity[0]
            .read(cx)
            .value()
            .trim()
            .to_owned();
        let email = self.onboarding_identity[1]
            .read(cx)
            .value()
            .trim()
            .to_owned();
        let shown = if name.is_empty() {
            "Your name".to_owned()
        } else {
            name
        };
        let enabled = usable && !self.welcome.saving;
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(div().text_color(colors.muted).child(text!(
                "This is used to identify the commits you create. Anyone will be able to see this information if you publish commits."
            )))
            .child(crate::controls::field("Name", colors).child(
                Input::new(&self.onboarding_identity[0]).aria_label("Name").disabled(!enabled),
            ))
            .child(crate::controls::field("Email", colors).child(
                Input::new(&self.onboarding_identity[1]).aria_label("Email").disabled(!enabled),
            ))
            // Desktop's configure-git preview: how a commit by this identity will look.
            .child(
                div()
                    .id("identity-preview")
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .pt_2()
                    .child(
                        div()
                            .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
                            .text_color(colors.muted)
                            .child(text!("This is how your commits will look in History")),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .p(px(10.))
                            .rounded(px(crate::controls::metrics::BUTTON_RADIUS))
                            .border_1()
                            .border_color(colors.border)
                            .bg(colors.background)
                            .child(inspection::author_avatar(&shown, &email, 20., None))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .child(text!("Fix all the things")),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
                                            .text_color(colors.muted)
                                            .child(text!(format!("{shown} • just now"))),
                                    ),
                            ),
                    ),
            )
            .children(self.welcome_error(colors))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .pt_2()
                    .child(
                        crate::controls::primary_button(
                            "identity-next",
                            "Finish",
                            enabled,
                            colors,
                            cx.listener(|this, _, window, cx| this.finish_welcome(window, cx)),
                        )
                        .justify_center()
                        .min_w(px(80.)),
                    )
                    .child(
                        button(
                            "identity-back",
                            "Cancel",
                            enabled,
                            colors,
                            cx.listener(|this, _, window, cx| this.welcome_step(Onboarding::Welcome, window, cx)),
                        )
                        .justify_center()
                        .min_w(px(80.)),
                    ),
            )
    }
}
