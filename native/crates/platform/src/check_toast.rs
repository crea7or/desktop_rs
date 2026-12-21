use windows::{
    Data::Xml::Dom::XmlDocument,
    UI::Notifications::{ToastNotification, ToastNotificationManager},
    Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
    core::HSTRING,
};

pub fn available(protocol: &str, executable: &std::path::Path) -> bool {
    let prefix = format!("\"{}\" ", executable.display());
    windows_registry::CURRENT_USER
        .open(format!(r"Software\Classes\{protocol}\shell\open\command"))
        .and_then(|key| key.get_string(""))
        .is_ok_and(|command| {
            command
                .get(..prefix.len())
                .is_some_and(|value| value.eq_ignore_ascii_case(&prefix))
        })
}

pub fn update(app_id: &str, protocol: &str, tag: &str, show: bool) -> bool {
    if !desktop_core::valid_check_notice_tag(tag)
        || !matches!(protocol, "desktop-native" | "desktop-native-toast-fixture")
    {
        return false;
    }
    // Use a background thread so COM calls never pump the GPUI window thread.
    if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
        return false;
    }
    let result = if show {
        display(app_id, protocol, tag)
    } else {
        ToastNotificationManager::History().and_then(|history| {
            history.RemoveGroupedTagWithId(
                &HSTRING::from(tag),
                &HSTRING::from("checks"),
                &HSTRING::from(app_id),
            )
        })
    };
    unsafe { CoUninitialize() };
    result.is_ok()
}

fn display(app_id: &str, protocol: &str, tag: &str) -> windows::core::Result<()> {
    let _ = windows_registry::CURRENT_USER
        .create(format!(r"Software\Classes\AppUserModelId\{app_id}"))
        .and_then(|key| key.set_string("DisplayName", "Desktop Native"));
    let target = format!("{protocol}://check/{tag}");
    // The target consists of a fixed scheme and a verified ASCII tag.
    let xml = HSTRING::from(format!(
        r#"<toast activationType="protocol" launch="{target}"><visual><binding template="ToastGeneric"><text>A pull request check failed</text><text>Open Desktop Native to review the checks.</text></binding></visual><actions><action content="View checks" arguments="{target}" activationType="protocol"/></actions><audio silent="true"/></toast>"#
    ));
    let document = XmlDocument::new()?;
    document.LoadXml(&xml)?;
    let toast = ToastNotification::CreateToastNotification(&document)?;
    toast.SetTag(&HSTRING::from(tag))?;
    toast.SetGroup(&HSTRING::from("checks"))?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(app_id))?.Show(&toast)
}
