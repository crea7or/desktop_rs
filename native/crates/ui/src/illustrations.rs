//! Desktop's colour illustrations, embedded and rendered as SVG images.

use gpui::{Image, ImageFormat};
use std::sync::{Arc, OnceLock};

macro_rules! illustration {
    ($name:ident, $file:literal) => {
        pub(crate) fn $name() -> Arc<Image> {
            static IMAGE: OnceLock<Arc<Image>> = OnceLock::new();
            IMAGE
                .get_or_init(|| {
                    Arc::new(Image::from_bytes(
                        ImageFormat::Svg,
                        include_bytes!(concat!("../assets/illustrations/", $file)).to_vec(),
                    ))
                })
                .clone()
        }
    };
}

illustration!(paper_stack, "paper-stack.svg");
illustration!(welcome_left_top, "welcome-illustration-left-top.svg");
illustration!(welcome_left_bottom, "welcome-illustration-left-bottom.svg");
illustration!(welcome_right, "welcome-illustration-right.svg");
illustration!(empty_no_repo, "empty-no-repo.svg");
illustration!(empty_no_branches, "empty-no-branches.svg");
illustration!(empty_no_pull_requests, "empty-no-pull-requests.svg");
illustration!(empty_no_commit, "empty-no-commit.svg");
illustration!(theme_light, "ghd_light.svg");
illustration!(theme_dark, "ghd_dark.svg");
illustration!(empty_no_file_selected, "empty-no-file-selected.svg");
