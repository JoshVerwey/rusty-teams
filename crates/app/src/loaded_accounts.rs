//! Several accounts side by side in one window (ADR 0063): one `AppState` per account, the one the
//! window shows, and the rest kept loaded and syncing behind it. Switching shows another account's
//! views in place, finding its chat, scroll position and drafts as they were.
//!
//! Each account is its own live session — its own sign-in browser profile, cache, engine and
//! presence link — not a tenant on a shared session as a guest org is (`loaded_orgs`). So where
//! `LoadedOrgs` opens guest orgs lazily on the home account's session, every account state here is
//! opened by the caller before [`install`] and simply kept. This generalises the in-place switching,
//! the one-call-at-a-time rule and the shared unread marks to independent accounts.

use std::collections::HashSet;

use gpui_kit::*;
use state::account_actions::AccountRequest;
use state::accounts::TeamsAccount;
use state::app_state::{AppEvent, AppHandle, AppState};

use crate::views::shell::{AppShell, OpenTarget, Startup};

/// One loaded account: its identity and its state. The subscription keeps the state's backend
/// events flowing to [`LoadedAccounts`], so the call rule and the unread marks stay shared.
struct LoadedAccount {
    account: TeamsAccount,
    state: Entity<AppState>,
    _subscription: Subscription,
}

pub struct LoadedAccounts {
    accounts: Vec<LoadedAccount>,
    shown: Entity<AppState>,
}

pub enum LoadedAccountsEvent {
    /// The window shows another account, or should open `open` in the one it shows.
    Shown { open: Option<OpenTarget> },
}

impl EventEmitter<LoadedAccountsEvent> for LoadedAccounts {}

struct LoadedAccountsHandle(Entity<LoadedAccounts>);

impl Global for LoadedAccountsHandle {}

/// Holds every account's state and shows the active one. The caller opens one session per account
/// (its own browser profile, cache and backend) and hands the states here; this shows them and
/// switches between them in place. `None` when there is no account to show.
pub fn install(
    accounts: Vec<(TeamsAccount, Entity<AppState>)>,
    active: Option<&str>,
    cx: &mut App,
) -> Option<Entity<LoadedAccounts>> {
    let mut shown = None;
    let mut opened = Vec::new();
    for (account, state) in accounts {
        if Some(account.id.as_str()) == active {
            shown = Some(state.clone());
        }
        opened.push((account, state));
    }
    let shown = shown.or_else(|| opened.first().map(|(_, state)| state.clone()))?;
    let shown_id = opened
        .iter()
        .find(|(_, state)| *state == shown)
        .map(|(account, _)| account.id.clone());
    // The account list reaches every state, as the org list does for guest orgs, so the sidebar's
    // switcher can read it from whichever state the window shows.
    let list: Vec<TeamsAccount> = opened.iter().map(|(account, _)| account.clone()).collect();
    for (_, state) in &opened {
        state.update(cx, |state, _| {
            state.accounts = list.clone();
        });
    }
    let accounts = cx.new(|cx| {
        let accounts = opened
            .into_iter()
            .map(|(account, state)| {
                let _subscription = cx.subscribe(&state, LoadedAccounts::on_state_event);
                LoadedAccount {
                    account,
                    state,
                    _subscription,
                }
            })
            .collect();
        LoadedAccounts {
            accounts,
            shown: shown.clone(),
        }
    });
    cx.set_global(LoadedAccountsHandle(accounts.clone()));
    shown.update(cx, |state, cx| {
        state.set_shown(true);
        cx.notify();
    });
    if let Some(shown_id) = shown_id {
        accounts.update(cx, |accounts, cx| {
            accounts.set_active_account(&shown_id, cx);
        });
    }
    cx.set_global(AppHandle(shown.clone()));
    Some(accounts)
}

/// The loaded account that holds the call, if one does.
pub fn call_holder(cx: &App) -> Option<Entity<AppState>> {
    handle(cx)?
        .read(cx)
        .states()
        .into_iter()
        .find(|state| state.read(cx).call.is_some())
}

/// The account a quit or a sign-out asks about: the one that holds the call, else the shown one.
pub fn call_or_shown(cx: &App) -> Option<Entity<AppState>> {
    call_holder(cx).or_else(|| Some(handle(cx)?.read(cx).shown().clone()))
}

pub fn handle(cx: &App) -> Option<Entity<LoadedAccounts>> {
    cx.try_global::<LoadedAccountsHandle>()
        .map(|handle| handle.0.clone())
}

impl LoadedAccounts {
    pub fn shown(&self) -> &Entity<AppState> {
        &self.shown
    }

    /// The account states in list order.
    pub fn states(&self) -> Vec<Entity<AppState>> {
        self.accounts
            .iter()
            .map(|account| account.state.clone())
            .collect()
    }

    fn on_state_event(
        &mut self,
        state: Entity<AppState>,
        event: &AppEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            AppEvent::Account(AccountRequest::Show { account_id }) => {
                self.show(account_id, None, cx);
            }
            AppEvent::Sidebar => self.share_unread(&state, cx),
            AppEvent::Call => self.follow_call(cx),
            _ => {}
        }
    }

    /// Shows `account_id` in place. An unknown id is ignored: the window keeps what it shows.
    fn show(&mut self, account_id: &str, open: Option<OpenTarget>, cx: &mut Context<Self>) {
        let Some(target) = self
            .accounts
            .iter()
            .find(|account| account.account.id == account_id)
            .map(|account| account.state.clone())
        else {
            return;
        };
        self.show_state(target, open, cx);
    }

    fn show_state(
        &mut self,
        target: Entity<AppState>,
        open: Option<OpenTarget>,
        cx: &mut Context<Self>,
    ) {
        if target != self.shown {
            let previous = std::mem::replace(&mut self.shown, target.clone());
            previous.update(cx, |state, cx| {
                state.set_shown(false);
                cx.notify();
            });
            target.update(cx, |state, cx| {
                state.set_shown(true);
                cx.emit(AppEvent::Status);
                cx.notify();
            });
            let active_id = self
                .accounts
                .iter()
                .find(|account| account.state == target)
                .map(|account| account.account.id.clone());
            if let Some(active_id) = active_id {
                self.set_active_account(&active_id, cx);
            }
            cx.set_global(AppHandle(target.clone()));
            if let Some(center) = crate::views::shell::notification_center(cx) {
                center.update(cx, |center, cx| center.show(&target, cx));
            }
        }
        cx.emit(LoadedAccountsEvent::Shown { open });
        cx.notify();
    }

    /// One call at a time across accounts: the others refuse a second one, and the call windows and
    /// call sounds follow the account that holds the call, as across guest orgs.
    pub(crate) fn follow_call(&mut self, cx: &mut Context<Self>) {
        let states = self.states();
        let holder = states
            .iter()
            .find(|state| state.read(cx).call.is_some())
            .cloned();
        for state in &states {
            let elsewhere = holder.as_ref().is_some_and(|holder| holder != state);
            state.update(cx, |state, _| state.call_elsewhere = elsewhere);
        }
        let target = holder.unwrap_or_else(|| self.shown.clone());
        for state in &states {
            state.read(cx).sync_call_presence();
        }
        if let Some(center) = crate::views::shell::notification_center(cx) {
            center.update(cx, |center, cx| center.follow_call(&target, cx));
        }
        if let Some(windows) = crate::views::shell::call_windows(cx) {
            windows.update(cx, |windows, _| windows.follow(&target));
        }
        // Deferred: it reads the loaded accounts, which are being updated here.
        #[cfg(target_os = "macos")]
        cx.defer(move |cx| crate::mac_terminate::note_calls(&target, cx));
    }

    /// A loaded account counts its unread chats in every other account's switcher badge, as a guest
    /// org counts them in the account menu.
    fn share_unread(&mut self, source: &Entity<AppState>, cx: &mut Context<Self>) {
        let Some(account_id) = self
            .accounts
            .iter()
            .find(|account| &account.state == source)
            .map(|account| account.account.id.clone())
        else {
            return;
        };
        let chats: HashSet<String> =
            crate::notify::unread_conversation_ids(&source.read(cx).sidebar)
                .into_iter()
                .map(str::to_owned)
                .collect();
        for other in self.states().into_iter().filter(|other| other != source) {
            other.update(cx, |state, cx| {
                if state.account_unread.get(&account_id) != Some(&chats) {
                    state
                        .account_unread
                        .insert(account_id.clone(), chats.clone());
                    cx.notify();
                }
            });
        }
    }

    /// Marks `account_id` as the shown account in every state, so the switcher checks the right
    /// row whichever state the sidebar reads from.
    fn set_active_account(&mut self, account_id: &str, cx: &mut Context<Self>) {
        for state in self.states() {
            state.update(cx, |state, cx| {
                if state.active_account.as_deref() != Some(account_id) {
                    state.active_account = Some(account_id.to_owned());
                    cx.notify();
                }
            });
        }
    }
}

/// The main window's root: the shown account's views. Each account keeps its own views once shown,
/// so switching back finds its chat, scroll position and drafts as they were.
pub struct MainRoot {
    shells: Vec<(Entity<AppState>, Entity<AppShell>)>,
    shown: Entity<AppShell>,
    _subscription: Subscription,
    _focus_lost: Subscription,
}

impl MainRoot {
    pub fn new(
        open_target: Option<OpenTarget>,
        startup: Startup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> MainRoot {
        let accounts = handle(cx).expect("loaded accounts are installed before the main window");
        let state = accounts.read(cx).shown().clone();
        let shell = cx.new(|cx| AppShell::new(state.clone(), open_target, startup, window, cx));
        accounts.update(cx, |accounts, cx| accounts.follow_call(cx));
        let root = MainRoot {
            shells: vec![(state, shell.clone())],
            shown: shell,
            _subscription: cx.subscribe_in(&accounts, window, Self::on_accounts_event),
            _focus_lost: cx.on_focus_lost(window, Self::refocus_shown_shell),
        };
        root.claim_close(window, cx);
        root
    }

    fn on_accounts_event(
        &mut self,
        accounts: &Entity<LoadedAccounts>,
        event: &LoadedAccountsEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            LoadedAccountsEvent::Shown { open } => {
                let state = accounts.read(cx).shown().clone();
                let known = self
                    .shells
                    .iter()
                    .find(|(known, _)| *known == state)
                    .map(|(_, shell)| shell.clone());
                let shell = match known {
                    Some(shell) => {
                        shell.update(cx, |shell, cx| {
                            shell.take_focus(window, cx);
                            if let Some(open) = open.clone() {
                                shell.open_later(open, cx);
                            }
                        });
                        shell
                    }
                    None => {
                        let shell = cx.new(|cx| {
                            AppShell::new(
                                state.clone(),
                                open.clone(),
                                Startup::default(),
                                window,
                                cx,
                            )
                        });
                        self.shells.push((state, shell.clone()));
                        self.claim_close(window, cx);
                        shell
                    }
                };
                self.shown = shell;
                cx.notify();
            }
        }
    }

    /// A focused element can vanish, like a call button when the call ends; shortcuts then still
    /// need the shell.
    fn refocus_shown_shell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.shown
            .update(cx, |shell, cx| shell.restore_focus(window, cx));
    }

    /// The platform keeps one close handler per window, the last one set: every new shell sets its
    /// own, so the root sets it again for whichever shell it shows.
    fn claim_close(&self, window: &mut Window, cx: &mut Context<Self>) {
        let root = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            root.update(cx, |root, cx| {
                root.shown
                    .update(cx, |shell, cx| shell.may_close(window, cx))
            })
            .unwrap_or(true)
        })
    }
}

impl Render for MainRoot {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.shown.clone())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui_kit::{AppContext as _, Entity, TestAppContext};
    use state::account_context::TeamsContext;
    use state::accounts::TeamsAccount;
    use store::Store;

    use super::install;
    use crate::app_state::{AppState, Mode};

    fn teams(id: &str) -> TeamsAccount {
        TeamsAccount {
            id: id.to_owned(),
            name: id.to_owned(),
            email: format!("{id}@example.test"),
            context: TeamsContext::Work,
        }
    }

    fn demo_state(cx: &mut TestAppContext) -> Entity<AppState> {
        cx.update(|cx| {
            cx.new(|_| {
                let mut state = AppState::new(
                    Arc::new(Store::open_in_memory().unwrap()),
                    Mode {
                        demo: true,
                        ..Mode::default()
                    },
                );
                state.shown = false;
                state
            })
        })
    }

    #[gpui_kit::test]
    fn the_window_shows_the_active_account_and_switches_in_place(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let ada = demo_state(cx);
        let gna = demo_state(cx);
        let accounts = cx.update(|cx| {
            install(
                vec![(teams("ada"), ada.clone()), (teams("gna"), gna.clone())],
                Some("ada"),
                cx,
            )
        });
        cx.run_until_parked();
        let accounts = accounts.expect("two accounts install");
        cx.update(|cx| {
            accounts.update(cx, |accounts, cx| {
                assert_eq!(*accounts.shown(), ada);
                assert_eq!(accounts.states().len(), 2);
                // The account list reached every state, for the sidebar's switcher.
                assert_eq!(ada.read(cx).switchable_accounts().len(), 2);
                assert_eq!(gna.read(cx).switchable_accounts().len(), 2);
                accounts.show("gna", None, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|cx| {
            accounts.update(cx, |accounts, _| {
                assert_eq!(*accounts.shown(), gna);
            });
            // Switching moved the shown mark, as it does between guest orgs.
            assert!(gna.read(cx).shown && !ada.read(cx).shown);
        });
    }

    #[gpui_kit::test]
    fn an_unknown_account_id_leaves_the_window_alone(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let ada = demo_state(cx);
        let accounts = cx.update(|cx| install(vec![(teams("ada"), ada.clone())], None, cx));
        cx.run_until_parked();
        let accounts = accounts.expect("one account installs");
        cx.update(|cx| {
            accounts.update(cx, |accounts, cx| {
                accounts.show("nobody", None, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|cx| {
            accounts.update(cx, |accounts, _| {
                assert_eq!(*accounts.shown(), ada);
            });
        });
    }
}
