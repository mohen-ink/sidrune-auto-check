use crate::models::{Account, AccountView, LogEntry, PersistedState};
use chrono::{FixedOffset, Utc};
use std::fs;
use std::path::{Path, PathBuf};
use tokio::sync::RwLock;
use uuid::Uuid;

const MAX_LOGS: usize = 500;

/// Returns current Beijing time (UTC+8).
pub fn beijing_now() -> chrono::DateTime<FixedOffset> {
    let offset = FixedOffset::east_opt(8 * 3600).expect("valid UTC+8 offset");
    Utc::now().with_timezone(&offset)
}

/// Returns today's date string in Beijing time (`YYYY-MM-DD`).
pub fn beijing_today() -> String {
    beijing_now().format("%Y-%m-%d").to_string()
}

/// Returns formatted timestamp in Beijing time (`YYYY-MM-DD HH:MM:SS`).
pub fn beijing_timestamp() -> String {
    beijing_now().format("%Y-%m-%d %H:%M:%S").to_string()
}

pub struct StateStore {
    file_path: PathBuf,
    inner: RwLock<PersistedState>,
}

impl StateStore {
    pub fn new(app_data_dir: &Path) -> Result<Self, String> {
        fs::create_dir_all(app_data_dir)
            .map_err(|e| format!("Failed to create app data directory: {e}"))?;
        let file_path = app_data_dir.join("state.json");

        let state = if file_path.exists() {
            match fs::read_to_string(&file_path) {
                Ok(content) => serde_json::from_str::<PersistedState>(&content).unwrap_or_default(),
                Err(_) => PersistedState::default(),
            }
        } else {
            PersistedState::default()
        };

        Ok(Self {
            file_path,
            inner: RwLock::new(state),
        })
    }

    pub async fn read_state(&self) -> PersistedState {
        self.inner.read().await.clone()
    }

    pub async fn update_state<F, R>(&self, f: F) -> Result<R, String>
    where
        F: FnOnce(&mut PersistedState) -> R,
    {
        let mut guard = self.inner.write().await;
        let res = f(&mut guard);
        self.persist_locked(&guard)?;
        Ok(res)
    }

    pub async fn add_log(
        &self,
        level: &str,
        category: &str,
        account: Option<&str>,
        message: impl Into<String>,
    ) {
        let entry = LogEntry {
            id: Uuid::new_v4().to_string(),
            timestamp: beijing_timestamp(),
            level: level.to_string(),
            category: category.to_string(),
            account: account.map(|s| s.to_string()),
            message: message.into(),
        };
        let _ = self
            .update_state(|state| {
                state.logs.insert(0, entry);
                if state.logs.len() > MAX_LOGS {
                    state.logs.truncate(MAX_LOGS);
                }
            })
            .await;
    }

    pub async fn get_account(&self, account_id: &str) -> Option<Account> {
        let guard = self.inner.read().await;
        guard.accounts.iter().find(|a| a.id == account_id).cloned()
    }

    pub fn to_account_view(account: &Account) -> AccountView {
        let today = beijing_today();
        let checked_in_today_local = account
            .last_checkin_date
            .as_deref()
            .map(|d| d == today)
            .unwrap_or(false);

        AccountView {
            id: account.id.clone(),
            user_id: account.user_id,
            username: account.username.clone(),
            email: account.email.clone(),
            enabled: account.enabled,
            token_expires_at: account.token_expires_at,
            token_invalid: account.token_invalid,
            last_checkin_date: account.last_checkin_date.clone(),
            checked_in_today_local,
            last_synced_at: account.last_synced_at.clone(),
            last_checkin_summary: account.last_checkin_summary.clone(),
            cached_user: account.cached_user.clone(),
            cached_profile: account.cached_profile.clone(),
            cached_activities: account.cached_activities.clone(),
            cached_history: account.cached_history.clone(),
            cached_checkin_records: account.cached_checkin_records.clone(),
            synced_checkin_months: account.synced_checkin_months.clone(),
        }
    }

    fn persist_locked(&self, state: &PersistedState) -> Result<(), String> {
        let json = serde_json::to_string_pretty(state)
            .map_err(|e| format!("Failed to serialize state: {e}"))?;
        let tmp_path = self.file_path.with_extension("json.tmp");
        fs::write(&tmp_path, json).map_err(|e| format!("Failed to write temp state: {e}"))?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600));
        }

        fs::rename(&tmp_path, &self.file_path)
            .map_err(|e| format!("Failed to commit state file: {e}"))?;
        Ok(())
    }
}
