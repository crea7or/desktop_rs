//! The Preferences tabs whose content isn't a list of stored settings: Desktop's Accounts
//! (`app/src/ui/preferences/accounts.tsx`) and Git (`git.tsx`) tabs.

use super::*;
use crate::controls::button;

impl Shell {
    fn preference_group(
        title: &'static str,
        description: &'static str,
        colors: Palette,
    ) -> gpui::Stateful<gpui::Div> {
        // Each group needs its own id: their text nodes would otherwise share one.
        div()
            .id(title)
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(text!(title)),
            )
            .child(div().text_color(colors.muted).child(text!(description)))
    }

    /// Desktop's Accounts tab: GitHub.com and GitHub Enterprise. Accounts are managed per
    /// repository host here, so the GitHub.com controls appear once a GitHub repository is open.
    pub(super) fn accounts_preferences(
        &self,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let github = Self::preference_group(
            "GitHub.com",
            "Sign in to your GitHub.com account to access your repositories.",
            colors,
        );
        let github = match &self.dialog.github {
            Some(state) if self.services.github.is_some() => {
                github.child(self.github_account_view(state.account_origin(), state, colors, cx))
            }
            _ => github.child(
                div()
                    .text_color(colors.muted)
                    .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
                    .child(text!("Open a repository hosted on GitHub.com to sign in.")),
            ),
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(github)
            .child(Self::preference_group(
                "GitHub Enterprise",
                "If you have a GitHub Enterprise or AE account at work, sign in to it to get access to your repositories. Enterprise sign-in isn't available in this preview.",
                colors,
            ))
            .into_any_element()
    }

    /// Desktop's Git tab: the author name and email used for commits. The port keeps the
    /// identity per repository, so the tab opens the active repository's identity dialog.
    pub(super) fn git_preferences(&self, colors: Palette, cx: &Context<Self>) -> gpui::AnyElement {
        Self::preference_group(
            "Author",
            "The name and email Git records on your commits.",
            colors,
        )
        .child(div().flex().child(button(
            "pref-git-identity",
            "Edit commit identity…",
            self.active.is_some(),
            colors,
            cx.listener(|shell, _, window, cx| shell.open_commit_identity(window, cx)),
        )))
        .when(self.active.is_none(), |group| {
            group.child(
                div()
                    .text_color(colors.muted)
                    .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
                    .child(text!("Open a repository to edit its commit identity.")),
            )
        })
        .into_any_element()
    }
}

impl Shell {
    /// Desktop's About dialog (`app/src/ui/about`): the mark, the name and version, and links.
    pub(super) fn about_view(&self, colors: Palette) -> gpui::AnyElement {
        let link = |id: &'static str, label: &'static str, url: &'static str| {
            crate::controls::link_button(id, label, true, colors, move |_, _, cx| cx.open_url(url))
        };
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .pt_2()
            // Desktop's About shows the app icon, then its heading in the content.
            .children(
                crate::controls::app_icon().map(|icon| gpui::img(icon).size(px(64.)).flex_none()),
            )
            .child(
                div()
                    .id("about-name")
                    .role(Role::Heading)
                    .aria_level(1)
                    .text_size(px(crate::controls::metrics::FONT_SIZE_MD))
                    .font_weight(gpui::FontWeight::BOLD)
                    .child(text!("About Desktop Native")),
            )
            .child(
                div()
                    .id("about-version")
                    .text_color(colors.muted)
                    .child(text!(format!("Version {}", env!("CARGO_PKG_VERSION")))),
            )
            .child(
                div()
                    .id("about-description")
                    .text_color(colors.muted)
                    .child(text!("An unofficial native port of GitHub Desktop.")),
            )
            .child(
                div()
                    .flex()
                    .gap_3()
                    // The port's own repository first, then the application it ports.
                    .child(link(
                        "about-port",
                        "Desktop Native on GitHub",
                        "https://github.com/crea7or/desktop_rs",
                    ))
                    .child(link(
                        "about-upstream",
                        "Original GitHub Desktop",
                        "https://github.com/desktop/desktop",
                    ))
                    .child(link(
                        "about-user-guides",
                        "User guides",
                        "https://docs.github.com/en/desktop",
                    )),
            )
            .into_any_element()
    }
}
