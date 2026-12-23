mod controls;
mod illustrations;
mod motion;
mod shell;
mod time;
mod typography;

pub mod demo;

pub use controls::{list_assets, load_asset};

pub use shell::{
    GitHubToast, RepositoryAccess, Shell, ShellServices, bindings, gpui_bounds, restored_bounds,
};

pub fn init_components(cx: &mut gpui::App) {
    gpui_component::init(cx);
}

pub fn component_root(
    shell: gpui::Entity<Shell>,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) -> gpui::Entity<gpui_component::Root> {
    use gpui::AppContext;
    cx.new(|cx| gpui_component::Root::new(shell, window, cx))
}
