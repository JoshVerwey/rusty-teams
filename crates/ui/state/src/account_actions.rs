//! Account switching for the window (ADR 0063): the account analogue of [`crate::org_actions`].
//!
//! Several accounts run side by side in one window, each its own live session. The sidebar lists
//! them and picking one shows it in place while the others keep syncing behind it, so this mirrors
//! the guest-org switcher rather than the relaunching «Switch account» of a single-account install.

use gpui_kit::Context;

use crate::accounts::TeamsAccount;
use crate::app_state::{AppEvent, AppState};

/// What the window does for an account: show it in place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountRequest {
    /// Show the account with this id in the window; the others stay loaded and keep syncing.
    Show { account_id: String },
}

impl AppState {
    /// The accounts to offer in the switcher, in list order.
    pub fn switchable_accounts(&self) -> &[TeamsAccount] {
        &self.accounts
    }

    /// Chats with new messages in `account_id`, for the switcher badge.
    pub fn account_unread_count(&self, account_id: &str) -> usize {
        self.account_unread
            .get(account_id)
            .map_or(0, |chats| chats.len())
    }

    /// Teams marks an account that needs the user to sign in again with a warning sign.
    pub fn account_needs_sign_in(&self, account_id: &str) -> bool {
        self.account_sign_in.contains(account_id)
    }

    /// Whether `account_id` is the account the window shows; the switcher checks that row.
    pub fn account_is_active(&self, account_id: &str) -> bool {
        self.active_account.as_deref() == Some(account_id)
    }

    /// Whether any account in the switcher needs the user to sign in again.
    pub fn any_account_needs_sign_in(&self) -> bool {
        self.switchable_accounts()
            .iter()
            .any(|account| self.account_needs_sign_in(&account.id))
    }

    /// Switches the window to `account_id` in place (ADR 0063). The account's own state keeps its
    /// chat, scroll position and drafts, as switching to a guest org does.
    pub fn show_account(&mut self, account_id: &str, cx: &mut Context<Self>) {
        cx.emit(AppEvent::Account(AccountRequest::Show {
            account_id: account_id.to_owned(),
        }));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui_kit::{AppContext as _, TestAppContext};
    use store::Store;

    use crate::accounts::TeamsAccount;
    use crate::app_state::{AppState, Mode};

    fn account(id: &str) -> TeamsAccount {
        TeamsAccount {
            id: id.to_owned(),
            name: id.to_owned(),
            email: format!("{id}@example.test"),
            context: crate::account_context::TeamsContext::Work,
        }
    }

    #[gpui_kit::test]
    fn the_switcher_lists_accounts_and_marks_unread_and_sign_in(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mode = Mode {
            demo: true,
            ..Mode::default()
        };
        let app = cx.update(|cx| {
            cx.new(|_| AppState::new(Arc::new(Store::open_in_memory().unwrap()), mode))
        });
        cx.update(|cx| {
            app.update(cx, |state, _| {
                state.accounts = vec![account("ada"), account("gna")];
                state.active_account = Some("gna".to_owned());
                state
                    .account_unread
                    .entry("gna".into())
                    .or_default()
                    .insert("chat".into());
                state.account_sign_in.insert("ada".into());
            });
        });
        cx.update(|cx| {
            app.update(cx, |state, _| {
                assert_eq!(state.switchable_accounts().len(), 2);
                assert_eq!(state.account_unread_count("gna"), 1);
                assert_eq!(state.account_unread_count("ada"), 0);
                assert!(state.account_needs_sign_in("ada"));
                assert!(!state.account_needs_sign_in("gna"));
                assert!(state.any_account_needs_sign_in());
                assert!(state.account_is_active("gna"));
                assert!(!state.account_is_active("ada"));
            });
        });
    }
}
