//! Detects when Microsoft refuses work-only Teams resources for a personal (MSA) account,
//! and reads the signed-in personal account name from the Teams Free page cache.

use std::sync::LazyLock;

use serde_json::Value;

/// The probe template. `__UNSEAL__` is replaced with [`crate::UNSEAL_SCRIPT`]: newer MSAL.js
/// seals its localStorage cache, and the probe has to open sealed entries to see the signed-in
/// account and the ready token.
const PERSONAL_SIGN_IN_TEMPLATE: &str = r#"(async () => {
  const now = Date.now();
  let activeHome = null;
  const accounts = [];
  const tokens = [];
  const add = (value, homeAccountId) => {
    if (typeof value !== 'string') return;
    const trimmed = value.trim();
    if (!trimmed || !trimmed.includes('@')) return;
    if (accounts.some((seen) => seen.name.toLowerCase() === trimmed.toLowerCase())) return;
    accounts.push({name: trimmed, home: homeAccountId || null});
  };
  const fromClaims = (claims, home) => {
    if (!claims || typeof claims !== 'object') return;
    add(claims.preferred_username, home);
    add(claims.upn, home);
    add(claims.email, home);
    add(claims.unique_name, home);
  };
  const take = (key, entry) => {
    if (key.endsWith('active-account-filters') && entry.homeAccountId) activeHome = entry.homeAccountId;
    add(entry.username, entry.homeAccountId);
    add(entry.preferred_username, entry.homeAccountId);
    add(entry.upn, entry.homeAccountId);
    add(entry.email, entry.homeAccountId);
    fromClaims(entry.claims, entry.homeAccountId);
    fromClaims(entry.idTokenClaims, entry.homeAccountId);
    if (entry.credentialType !== 'AccessToken') return;
    if (entry.tokenType && entry.tokenType !== 'Bearer') return;
    if (typeof entry.secret !== 'string' || !entry.secret) return;
    if (Number(entry.expiresOn) * 1000 <= now) return;
    if (/auth\.fl\.teams\.microsoft\.com/i.test(entry.target || '')) {
      tokens.push(entry.homeAccountId || null);
    }
  };
  // Plain entries count as they are; sealed ones (id, nonce, data) are opened with the
  // msal.cache.encryption cookie by the shared unseal script before they count.
  const sealed = [];
  for (let i = 0; i < localStorage.length; i++) {
    const key = localStorage.key(i) || '';
    let entry;
    try { entry = JSON.parse(localStorage.getItem(key)); } catch (error) { continue; }
    if (!entry || typeof entry !== 'object') continue;
    if (entry.id && entry.nonce && entry.data) sealed.push([key, entry]);
    else take(key, entry);
  }
  if (sealed.length) {
    const unsealEntries = __UNSEAL__;
    const memo = (window.__rustyTeamsUnsealed = window.__rustyTeamsUnsealed || new Map());
    for (const [key, entry] of await unsealEntries(sealed, memo)) take(key, entry);
  }
  // Bind the name and the ready token to the same account. A token seen before the
  // active-account record must not mark another identity ready.
  if (activeHome) {
    const active = accounts.find((entry) => entry.home === activeHome);
    if (!active) return {ready: false, account: null};
    return {ready: tokens.some((home) => home === activeHome), account: active.name};
  }
  const homes = [];
  for (const account of accounts) {
    if (account.home && !homes.includes(account.home)) homes.push(account.home);
  }
  for (const home of tokens) {
    if (home && !homes.includes(home)) homes.push(home);
  }
  if (homes.length > 1) return {ready: false, account: null};
  const home = homes.length === 1 ? homes[0] : null;
  const named = home
    ? accounts.find((entry) => entry.home === home)
    : (accounts.length === 1 ? accounts[0] : null);
  if (accounts.length > 1 && !named) return {ready: false, account: null};
  // A token without a home account id does not prove the named account is ready.
  const ready = tokens.some((tokenHome) => (home ? tokenHome === home : !tokenHome));
  return {ready, account: named ? named.name : null};
})()"#;

/// Personal ready check and account name from the Teams Free page's MSAL cache. Bearers never
/// leave the page; only a fresh `auth.fl.teams` token and, when the cache names one, the signed-in
/// account name come back.
pub static PERSONAL_SIGN_IN_EXPRESSION: LazyLock<String> =
    LazyLock::new(|| PERSONAL_SIGN_IN_TEMPLATE.replace("__UNSEAL__", crate::UNSEAL_SCRIPT));

/// What the Teams Free page reports about its session.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PersonalSignIn {
    pub ready: bool,
    pub account: Option<String>,
}

/// The account name only when the page is ready for that same account. A name without a
/// matching fresh token stays unnamed so the handoff keeps waiting instead of switching early.
pub fn ready_personal_account(sign_in: &PersonalSignIn) -> Option<String> {
    if !sign_in.ready {
        return None;
    }
    sign_in
        .account
        .as_deref()
        .map(str::trim)
        .filter(|account| !account.is_empty())
        .map(str::to_owned)
}

/// How the destination Teams Free profile compares with the account saved at the handoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PersonalAccountCheck {
    Match,
    Mismatch,
    Unverified,
}

/// Whether an account name in the handoff names the same Microsoft account. Names compare
/// case-insensitively, as Microsoft does.
pub fn personal_accounts_match(expected: &str, actual: &str) -> bool {
    expected.trim().eq_ignore_ascii_case(actual.trim())
}

/// Compares the account the handoff expects with what the personal page reports. With no
/// expected name the path is explicit (for example `--personal`) and no check is required;
/// otherwise a missing name or a not-ready page stays unverified instead of being accepted.
pub fn check_personal_account(
    expected: Option<&str>,
    sign_in: &PersonalSignIn,
) -> PersonalAccountCheck {
    let Some(expected) = expected
        .map(str::trim)
        .filter(|expected| !expected.is_empty())
    else {
        return PersonalAccountCheck::Match;
    };
    if !sign_in.ready {
        return PersonalAccountCheck::Unverified;
    }
    match sign_in
        .account
        .as_deref()
        .map(str::trim)
        .filter(|account| !account.is_empty())
    {
        Some(actual) if personal_accounts_match(expected, actual) => PersonalAccountCheck::Match,
        Some(_) => PersonalAccountCheck::Mismatch,
        None => PersonalAccountCheck::Unverified,
    }
}

pub fn parse_personal_sign_in(value: &Value) -> PersonalSignIn {
    if let Some(ready) = value.as_bool() {
        return PersonalSignIn {
            ready,
            account: None,
        };
    }
    PersonalSignIn {
        ready: value.get("ready").and_then(Value::as_bool).unwrap_or(false),
        account: value
            .get("account")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|account| !account.is_empty())
            .map(str::to_owned),
    }
}

/// Where Microsoft holds up a personal account until its owner accepts updated terms of use. Other
/// pages of that host, e.g. a password reset, are ones the user opened in the sign-in window.
const TERMS_PAGES: &str = "https://account.live.com/tou/";

/// Detail of the [`LoginRequired`](crate::Error::LoginRequired) error for
/// [`Transport::os_sso_took_personal_account`](crate::Transport::os_sso_took_personal_account).
pub const OS_SSO_TOOK_PERSONAL_ACCOUNT: &str =
    "OS single sign-on took a personal Microsoft account";

/// True when `url` asks a personal Microsoft account to accept updated terms of use.
pub fn is_personal_terms_page(url: &str) -> bool {
    url.starts_with(TERMS_PAGES)
}

/// True when a token or refresh failure means the IC3 / work Teams path rejected a consumer account.
///
/// Matches the `AADSTS9002332` refusal from the IC3 Gateway (`/consumers` is not served). That is a
/// permanent account-kind mismatch for the current work-account client, not a missing sign-in.
/// A personal account that OS single sign-on took and that never got as far as a token counts too.
pub fn is_consumer_token_refused(detail: &str) -> bool {
    let lower = detail.to_ascii_lowercase();
    lower.contains("aadsts9002332")
        || lower.contains("do not use the /consumers endpoint")
        || (lower.contains("azure active directory users only") && lower.contains("consumers"))
        || detail.contains(OS_SSO_TOOK_PERSONAL_ACCOUNT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_the_ic3_consumer_refusal() {
        let detail = "token refresh failed in teams: invalid_request: AADSTS9002332: \
            Application '39aaf054-81a5-48c7-a4f8-0293012095b9'(IC3 Gateway) is configured for use by \
            Azure Active Directory users only. Please do not use the /consumers endpoint to serve this request.";
        assert!(is_consumer_token_refused(detail));
    }

    #[test]
    fn ignores_ordinary_login_and_grant_failures() {
        assert!(!is_consumer_token_refused("sign in in the browser window"));
        assert!(!is_consumer_token_refused(
            "the Teams web app is not granted https://ic3.teams.office.com/Teams.AccessAsUser.All"
        ));
        assert!(!is_consumer_token_refused(
            "invalid_grant: AADSTS70043: The refresh token has expired"
        ));
    }

    #[test]
    fn detects_the_terms_page_of_a_personal_account() {
        assert!(is_personal_terms_page(
            "https://account.live.com/tou/accrue?mkt=EN-US"
        ));
        for other_url in [
            "http://account.live.com/tou/accrue",
            "https://account.live.com/ResetPassword.aspx",
            "https://account.live.com.evil.example/tou/accrue",
            "https://login.live.com/oauth20_authorize.srf",
            "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
            "https://teams.cloud.microsoft/",
        ] {
            assert!(!is_personal_terms_page(other_url), "{other_url}");
        }
    }

    #[test]
    fn detects_consumers_wording_without_the_aadsts_code() {
        assert!(is_consumer_token_refused(
            "Application 'ic3' is configured for use by Azure Active Directory users only. \
             Please do not use the /consumers endpoint to serve this request."
        ));
    }

    #[test]
    fn a_personal_sign_in_report_distinguishes_missing_and_different_accounts() {
        let sign_in = |ready, account: Option<&str>| PersonalSignIn {
            ready,
            account: account.map(str::to_owned),
        };
        assert_eq!(
            parse_personal_sign_in(
                &serde_json::json!({"ready": true, "account": " Ada@Example.Test "})
            ),
            sign_in(true, Some("Ada@Example.Test"))
        );
        assert_eq!(
            parse_personal_sign_in(&Value::Bool(true)),
            sign_in(true, None)
        );
        assert_eq!(
            parse_personal_sign_in(&serde_json::json!({"ready": true, "account": " "})),
            sign_in(true, None)
        );
        assert_eq!(
            check_personal_account(None, &sign_in(true, Some("b@example.test"))),
            PersonalAccountCheck::Match
        );
        assert_eq!(
            check_personal_account(
                Some("A@example.test"),
                &sign_in(true, Some("a@example.test"))
            ),
            PersonalAccountCheck::Match
        );
        assert_eq!(
            check_personal_account(
                Some("a@example.test"),
                &sign_in(true, Some("b@example.test"))
            ),
            PersonalAccountCheck::Mismatch
        );
        assert_eq!(
            check_personal_account(Some("a@example.test"), &sign_in(true, None)),
            PersonalAccountCheck::Unverified
        );
        assert_eq!(
            check_personal_account(
                Some("a@example.test"),
                &sign_in(false, Some("a@example.test"))
            ),
            PersonalAccountCheck::Unverified
        );
    }

    #[test]
    fn the_personal_sign_in_expression_reports_ready_and_account() {
        assert!(PERSONAL_SIGN_IN_EXPRESSION.contains("auth\\.fl\\.teams\\.microsoft\\.com"));
        assert!(PERSONAL_SIGN_IN_EXPRESSION.contains("AccessToken"));
        assert!(PERSONAL_SIGN_IN_EXPRESSION.contains("expiresOn"));
        assert!(PERSONAL_SIGN_IN_EXPRESSION.contains("username"));
        assert!(PERSONAL_SIGN_IN_EXPRESSION.contains("active-account-filters"));
        assert!(PERSONAL_SIGN_IN_EXPRESSION.contains("homeAccountId"));
    }

    #[test]
    fn the_page_report_binds_ready_to_the_active_account() {
        let report = |entries: &str| {
            let script = format!(
                "const store = new Map({entries});
                 global.localStorage = {{
                   get length() {{ return store.size; }},
                   key(i) {{ return [...store.keys()][i]; }},
                   getItem(k) {{ return store.get(k) ?? null; }}
                 }};
                 Promise.resolve({}).then((value) => {{
                   process.stdout.write(JSON.stringify(value));
                 }});",
                PERSONAL_SIGN_IN_EXPRESSION.as_str()
            );
            let output = std::process::Command::new("node")
                .args(["-e", &script])
                .output()
                .expect("node runs the Teams Free page probe");
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            parse_personal_sign_in(&serde_json::from_slice(&output.stdout).unwrap())
        };
        let fresh = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 3600)
            .to_string();
        let token = |home: &str| {
            format!(
                r#"{{"credentialType":"AccessToken","tokenType":"Bearer","secret":"t","expiresOn":"{fresh}","target":"https://auth.fl.teams.microsoft.com","homeAccountId":"{home}"}}"#
            )
        };
        let account =
            |name: &str, home: &str| format!(r#"{{"username":"{name}","homeAccountId":"{home}"}}"#);

        // Token A is stored before the active-account record for B, and B has no fresh token.
        let mixed = report(&format!(
            r#"[
              ["token-a", {}],
              ["account-a", {}],
              ["account-b", {}],
              ["msal.active-account-filters", "{{\"homeAccountId\":\"home-b\"}}"]
            ]"#,
            serde_json::to_string(&token("home-a")).unwrap(),
            serde_json::to_string(&account("ada@example.test", "home-a")).unwrap(),
            serde_json::to_string(&account("bea@example.test", "home-b")).unwrap(),
        ));
        assert_eq!(
            mixed,
            PersonalSignIn {
                ready: false,
                account: Some("bea@example.test".into())
            }
        );
        assert_eq!(
            check_personal_account(Some("bea@example.test"), &mixed),
            PersonalAccountCheck::Unverified
        );
        assert_eq!(ready_personal_account(&mixed), None);

        let matched = report(&format!(
            r#"[
              ["token-b", {}],
              ["account-b", {}],
              ["msal.active-account-filters", "{{\"homeAccountId\":\"home-b\"}}"]
            ]"#,
            serde_json::to_string(&token("home-b")).unwrap(),
            serde_json::to_string(&account("bea@example.test", "home-b")).unwrap(),
        ));
        assert_eq!(
            check_personal_account(Some("bea@example.test"), &matched),
            PersonalAccountCheck::Match
        );
        assert_eq!(
            ready_personal_account(&matched).as_deref(),
            Some("bea@example.test")
        );

        let ambiguous = report(&format!(
            r#"[
              ["token-a", {}],
              ["account-a", {}],
              ["token-b", {}],
              ["account-b", {}]
            ]"#,
            serde_json::to_string(&token("home-a")).unwrap(),
            serde_json::to_string(&account("ada@example.test", "home-a")).unwrap(),
            serde_json::to_string(&token("home-b")).unwrap(),
            serde_json::to_string(&account("bea@example.test", "home-b")).unwrap(),
        ));
        assert_eq!(
            ambiguous,
            PersonalSignIn {
                ready: false,
                account: None
            }
        );

        // No active-account record, one named account, and a fresh token with no home id.
        let unkeyed = report(&format!(
            r#"[
              ["token", {}],
              ["account-a", {}]
            ]"#,
            serde_json::to_string(&serde_json::json!({
                "credentialType": "AccessToken",
                "tokenType": "Bearer",
                "secret": "t",
                "expiresOn": fresh,
                "target": "https://auth.fl.teams.microsoft.com"
            }))
            .unwrap(),
            serde_json::to_string(&account("ada@example.test", "home-a")).unwrap(),
        ));
        assert_eq!(
            unkeyed,
            PersonalSignIn {
                ready: false,
                account: Some("ada@example.test".into())
            }
        );
        assert_eq!(
            check_personal_account(Some("ada@example.test"), &unkeyed),
            PersonalAccountCheck::Unverified
        );
    }

    #[test]
    fn the_page_report_opens_sealed_entries() {
        let fresh = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 3600)
            .to_string();
        // Seal a token and an account entry the way MSAL.js does: HKDF over the
        // msal.cache.encryption key with the entry nonce as salt and the client id from the
        // storage key as info, then AES-GCM with a zero IV. The probe has to open both before
        // it can name the account or call it ready.
        let script = format!(
            r#"(async () => {{
                function b64url(bytes) {{
                    return btoa(String.fromCharCode(...bytes)).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
                }}
                const sealing = {{
                    id: "11111111-2222-3333-4444-555555555555",
                    key: b64url(Uint8Array.from({{length: 32}}, (_, index) => index + 1)),
                }};
                global.document = {{cookie: "msal.cache.encryption=" + encodeURIComponent(JSON.stringify(sealing))}};
                global.window = {{}};
                const bytes = (text) => Uint8Array.from(atob(text.replace(/-/g, "+").replace(/_/g, "/").padEnd(Math.ceil(text.length / 4) * 4, "=")), (character) => character.charCodeAt(0));
                const base = await crypto.subtle.importKey("raw", bytes(sealing.key), "HKDF", false, ["deriveKey"]);
                // MSAL seals every entry under its own nonce, which is also the HKDF salt, and
                // binds it to the client id in its storage key, or to an empty context when the
                // key has none. Seal each entry the same way so the probe can open it.
                const seal = async (key, entry) => {{
                    const nonce = crypto.getRandomValues(new Uint8Array(16));
                    const match = String(key).match(/[0-9a-f]{{8}}-[0-9a-f]{{4}}-[0-9a-f]{{4}}-[0-9a-f]{{4}}-[0-9a-f]{{12}}/i);
                    const context = match ? match[0] : "";
                    const derived = await crypto.subtle.deriveKey(
                        {{name: "HKDF", salt: nonce, hash: "SHA-256", info: new TextEncoder().encode(context)}},
                        base, {{name: "AES-GCM", length: 256}}, false, ["encrypt"]);
                    return JSON.stringify({{
                        id: sealing.id,
                        nonce: b64url(nonce),
                        data: b64url(new Uint8Array(await crypto.subtle.encrypt(
                            {{name: "AES-GCM", iv: new Uint8Array(12)}}, derived, new TextEncoder().encode(JSON.stringify(entry))))),
                    }});
                }};
                const tokenKey = "msal.client.token.keys.aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
                const accountKey = "msal.client.account";
                const token = await seal(tokenKey, {{credentialType: "AccessToken", tokenType: "Bearer", secret: "t", expiresOn: "{fresh}", target: "https://auth.fl.teams.microsoft.com", homeAccountId: "home-a"}});
                const account = await seal(accountKey, {{username: "ada@example.test", homeAccountId: "home-a"}});
                const store = new Map([
                    [tokenKey, token],
                    [accountKey, account],
                    ["msal.active-account-filters", JSON.stringify({{homeAccountId: "home-a"}})],
                ]);
                global.localStorage = {{
                    get length() {{ return store.size; }},
                    key(i) {{ return [...store.keys()][i]; }},
                    getItem(k) {{ return store.get(k) ?? null; }},
                }};
                const value = await {};
                process.stdout.write(JSON.stringify(value));
            }})().catch((error) => {{ console.error(error); process.exit(1); }});"#,
            PERSONAL_SIGN_IN_EXPRESSION.as_str()
        );
        let output = std::process::Command::new("node")
            .args(["-e", &script])
            .output()
            .expect("node runs the Teams Free page probe");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let sign_in = parse_personal_sign_in(&serde_json::from_slice(&output.stdout).unwrap());
        assert_eq!(
            sign_in,
            PersonalSignIn {
                ready: true,
                account: Some("ada@example.test".into())
            }
        );
        assert_eq!(
            check_personal_account(Some("ada@example.test"), &sign_in),
            PersonalAccountCheck::Match
        );
        assert_eq!(
            ready_personal_account(&sign_in).as_deref(),
            Some("ada@example.test")
        );
    }
}
