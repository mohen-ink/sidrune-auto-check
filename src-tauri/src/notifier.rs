use tauri::AppHandle;
use tauri_plugin_notification::NotificationExt;

/// Extension point for future notification channels (Bark, Telegram, Feishu, Webhook, etc.).
pub trait Notifier: Send + Sync {
    fn send(&self, title: &str, body: &str);
}

pub struct DesktopNotifier {
    app: AppHandle,
}

impl DesktopNotifier {
    pub fn new(app: AppHandle) -> Self {
        Self { app }
    }
}

impl Notifier for DesktopNotifier {
    fn send(&self, title: &str, body: &str) {
        let _ = self
            .app
            .notification()
            .builder()
            .title(title)
            .body(body)
            .show();
    }
}

pub fn notify_if_enabled(app: &AppHandle, enabled: bool, title: &str, body: &str) {
    if !enabled {
        return;
    }
    let notifier = DesktopNotifier::new(app.clone());
    notifier.send(title, body);
}
