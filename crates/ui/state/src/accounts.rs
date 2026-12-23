//! The list of signed-in Microsoft accounts and which one the window shows (ADR 0063).
//!
//! This is the multi-account world that replaces the single slot of [`account_context`]: every
//! account here is a full identity — its own sign-in, cache and browser profile — not a tenant
//! riding the home account's session as a guest org is (`app_base::orgs`). Each identity runs as
//! its own [`Account`] (ADR 0030): the install's original one keeps the default data folder, so a
//! single-account install changes nothing when it upgrades, and later accounts get a named sibling
//! folder (`RustyTeams-<id>`) carrying its own cache, context and sign-in browser profile.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use store::account::Account;

use crate::account_context::{AccountContext, TeamsContext};

pub const ACCOUNTS_FILE: &str = "accounts.json";

/// One signed-in Microsoft identity (ADR 0063).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamsAccount {
    /// Stable slug for cache and browser-profile names; see [`TeamsAccount::valid_id`].
    pub id: String,
    /// Name shown in the account switcher.
    pub name: String,
    /// The account's email; empty until it has signed in.
    #[serde(default)]
    pub email: String,
    /// Work Teams or Personal Teams Free.
    pub context: TeamsContext,
}

impl TeamsAccount {
    /// An id ends up in file and folder names, so it stays a conservative slug: 1 to 32 of
    /// `a-z`, `0-9`, `-` and `_`, matching what `store::account` already allows.
    pub fn valid_id(id: &str) -> bool {
        !id.is_empty()
            && id.len() <= 32
            && id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    }

    /// The [`Account`] this identity runs as. The install's original account keeps the default
    /// folder, where its cache, context and browser profile already are; every later account gets
    /// a named sibling folder (ADR 0030), which the session and its sign-in browser scope by.
    pub fn account(&self, primary: bool) -> Account {
        if primary {
            Account::default()
        } else {
            Account::named(&self.id).unwrap_or_default()
        }
    }
}

/// The persisted account list (`accounts.json`) and the account the window shows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Accounts {
    /// In the order they were added; the first is the install's original account.
    #[serde(default)]
    pub accounts: Vec<TeamsAccount>,
    /// `id` of the account the window shows; `None` or an unknown id falls back to the first.
    #[serde(default)]
    pub active: Option<String>,
}

impl Accounts {
    pub fn path(account: &Account) -> Option<PathBuf> {
        account
            .data_local_dir()
            .map(|root| root.join(ACCOUNTS_FILE))
    }

    /// The account the window shows: the active id's match, else the first, else nothing.
    pub fn active_account(&self) -> Option<&TeamsAccount> {
        self.active
            .as_deref()
            .and_then(|id| self.accounts.iter().find(|account| account.id == id))
            .or_else(|| self.accounts.first())
    }

    pub fn active_id(&self) -> Option<&str> {
        self.active_account().map(|account| account.id.as_str())
    }

    /// The first account is the install's original one; it keeps the legacy names.
    pub fn is_primary(&self, account: &TeamsAccount) -> bool {
        self.accounts
            .first()
            .is_some_and(|first| first.id == account.id)
    }

    /// A missing or unreadable file is an empty list; the cold-start prompt decides from there.
    pub fn load(path: &Path) -> Accounts {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Writes atomically beside the live file and renames, so an interrupted save cannot leave a
    /// truncated list. Windows cannot rename over an existing file, so the live file moves aside
    /// first and a failed replace puts it back — the same dance [`AccountContext::save`] makes.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        if path.exists() && !path.is_file() {
            return Err(std::io::Error::other("accounts path is not a file"));
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, &bytes)?;
        if path.is_file() {
            let backup = path.with_extension("json.bak");
            std::fs::rename(path, &backup)?;
            match std::fs::rename(&tmp, path) {
                Ok(()) => {
                    let _ = std::fs::remove_file(&backup);
                    Ok(())
                }
                Err(error) => {
                    let _ = std::fs::rename(&backup, path);
                    Err(error)
                }
            }
        } else {
            std::fs::rename(&tmp, path)
        }
    }

    /// The account list of an install: `accounts.json` when it exists, otherwise the single
    /// saved context migrated into a one-account list. `None` for a fresh install with no saved
    /// context, which stays on the cold-start email prompt (ADR 0031).
    pub fn load_or_migrate(account: &Account) -> Option<Accounts> {
        let path = Self::path(account)?;
        if path.is_file() {
            return Some(Accounts::load(&path));
        }
        let context_path = AccountContext::path(account)?;
        let context = AccountContext::load_saved(&context_path)?;
        Some(Accounts::from_account_context(&context))
    }

    /// The one account an existing single-context install had becomes the first account. Its id
    /// slugs from the typed or handed-off email; the name is that email until renamed.
    pub fn from_account_context(context: &AccountContext) -> Accounts {
        let email = context
            .typed_email()
            .or_else(|| context.personal_account.as_deref())
            .unwrap_or("")
            .to_owned();
        let id = account_id(&email, context.context);
        let name = if email.is_empty() {
            match context.context {
                TeamsContext::Work => "Work".to_owned(),
                TeamsContext::Personal => "Personal".to_owned(),
            }
        } else {
            email.clone()
        };
        Accounts {
            accounts: vec![TeamsAccount {
                id,
                name,
                email,
                context: context.context,
            }],
            active: None,
        }
    }

    /// The slug id a new account with this email and context gets (see [`account_id`]).
    pub fn id_for(email: &str, context: TeamsContext) -> String {
        account_id(email, context)
    }

    /// Append `account` to the list. Returns `false`, leaving the list unchanged, when its id is
    /// not a [`TeamsAccount::valid_id`] or an account with that id is already listed. Saving is
    /// the caller's job, so a rejected append cannot leave a half-written file behind.
    pub fn add(&mut self, account: TeamsAccount) -> bool {
        if !TeamsAccount::valid_id(&account.id)
            || self
                .accounts
                .iter()
                .any(|existing| existing.id == account.id)
        {
            return false;
        }
        self.accounts.push(account);
        true
    }
}

/// A conservative slug for a new account id: the email's local part when there is one, else the
/// context name. Invalid characters become `-`, and the result is always a [`TeamsAccount::valid_id`].
fn account_id(email: &str, context: TeamsContext) -> String {
    let local = email.split('@').next().unwrap_or("");
    let slug: String = local
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .take(32)
        .collect();
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        return match context {
            TeamsContext::Work => "work".to_owned(),
            TeamsContext::Personal => "personal".to_owned(),
        };
    }
    slug.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(id: &str, context: TeamsContext) -> TeamsAccount {
        TeamsAccount {
            id: id.to_owned(),
            name: id.to_owned(),
            email: format!("{id}@example.test"),
            context,
        }
    }

    #[test]
    fn the_saved_context_becomes_the_first_account() {
        let context = AccountContext {
            context: TeamsContext::Work,
            account_key: "ada@example.test".to_owned(),
            personal_account: None,
        };
        let accounts = Accounts::from_account_context(&context);
        assert_eq!(accounts.accounts.len(), 1);
        let first = &accounts.accounts[0];
        assert_eq!(first.id, "ada");
        assert_eq!(first.email, "ada@example.test");
        assert_eq!(first.name, "ada@example.test");
        assert_eq!(first.context, TeamsContext::Work);
        assert_eq!(accounts.active, None);
    }

    #[test]
    fn a_handoff_account_names_the_first_account_from_its_email() {
        let context = AccountContext {
            context: TeamsContext::Personal,
            account_key: String::new(),
            personal_account: Some("grace@example.test".to_owned()),
        };
        let accounts = Accounts::from_account_context(&context);
        assert_eq!(accounts.accounts[0].id, "grace");
        assert_eq!(accounts.accounts[0].email, "grace@example.test");
    }

    #[test]
    fn a_context_without_an_email_falls_back_to_a_context_id() {
        let context = AccountContext {
            context: TeamsContext::Personal,
            account_key: String::new(),
            personal_account: None,
        };
        let accounts = Accounts::from_account_context(&context);
        assert_eq!(accounts.accounts[0].id, "personal");
        assert_eq!(accounts.accounts[0].name, "Personal");
        assert_eq!(accounts.accounts[0].email, "");
    }

    #[test]
    fn the_primary_account_keeps_the_default_folder_and_later_ones_get_a_named_one() {
        let ada = account("ada", TeamsContext::Work);
        let gna = account("gna", TeamsContext::Work);
        // The install's original account runs as the default folder; later accounts as named ones.
        assert_eq!(ada.account(true), Account::default());
        assert_eq!(gna.account(false), Account::named("gna").unwrap());
        assert_ne!(gna.account(false), Account::default());
        // Each named identity lands in a folder of its own.
        assert_ne!(
            gna.account(false),
            account("woolpert", TeamsContext::Work).account(false)
        );
    }

    #[test]
    fn the_active_account_falls_back_to_the_first() {
        let mut accounts = Accounts {
            accounts: vec![
                account("ada", TeamsContext::Work),
                account("gna", TeamsContext::Work),
            ],
            active: None,
        };
        assert_eq!(accounts.active_id(), Some("ada"));
        accounts.active = Some("gna".to_owned());
        assert_eq!(accounts.active_id(), Some("gna"));
        accounts.active = Some("missing".to_owned());
        assert_eq!(accounts.active_id(), Some("ada"));
    }

    #[test]
    fn saving_and_loading_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        let accounts = Accounts {
            accounts: vec![account("ada", TeamsContext::Work)],
            active: Some("ada".to_owned()),
        };
        accounts.save(&path).unwrap();
        assert_eq!(Accounts::load(&path), accounts);
    }

    #[test]
    fn ids_are_conservative_slugs() {
        assert!(TeamsAccount::valid_id("ada"));
        assert!(TeamsAccount::valid_id("woolpert-2"));
        assert!(!TeamsAccount::valid_id(""));
        assert!(!TeamsAccount::valid_id("Ada"));
        assert!(!TeamsAccount::valid_id("ada@example"));
        assert!(!TeamsAccount::valid_id(&"a".repeat(33)));
    }

    #[test]
    fn a_long_email_local_part_still_slugs_into_a_valid_id() {
        let id = account_id(
            "a-very-long-local-part-that-overflows.example.test",
            TeamsContext::Work,
        );
        assert!(TeamsAccount::valid_id(&id));
        assert_eq!(id.chars().count(), 32);
    }

    #[test]
    fn adding_appends_a_new_account_and_rejects_duplicates_and_bad_ids() {
        let mut accounts = Accounts {
            accounts: vec![account("ada", TeamsContext::Work)],
            active: None,
        };
        let gna = account("gna", TeamsContext::Work);
        assert!(accounts.add(gna.clone()));
        assert_eq!(accounts.accounts.len(), 2);
        // The same id twice is rejected and leaves the list untouched.
        assert!(!accounts.add(gna));
        assert_eq!(accounts.accounts.len(), 2);
        // An id that is not a valid slug is rejected too.
        assert!(!accounts.add(account("not a slug", TeamsContext::Work)));
        assert_eq!(accounts.accounts.len(), 2);
    }

    #[test]
    fn id_for_slugs_the_email_local_part() {
        let id = Accounts::id_for("Ada.Lovelace@Example.test", TeamsContext::Work);
        assert_eq!(id, "ada-lovelace");
        assert!(TeamsAccount::valid_id(&id));
    }
}
