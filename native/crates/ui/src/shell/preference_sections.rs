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
        let github = match &self.github {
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
            self.active.is_some() && self.services.repositories.is_some(),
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
