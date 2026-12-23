---
status: proposed
date: 2026-12-23
superseded-by:
---

# ADR 0063: Several accounts in one window, switching in place

## Context

One person can hold several *separate* Microsoft accounts: a work account and a personal (Teams Free) account of their own, plus client tenants that each come with their own login. Two shapes exist today and neither fits. ADR 0030 runs one process per account (`teams --account <name>`): its own window, tray, data folder, browser profile and debug port, fully isolated, but with no way to switch inside the app — the ROADMAP still lists "no account picker in the app yet". Guest orgs (ADR 0017, switching in place per ADR 0041) hold several tenants in one window, but their sync runs on the home account's session (`Session::in_tenant`, "no second sign-in"), so they model one identity across tenants, not several logins.

Issue #395 plans several accounts in one window, and ADR 0041 built its precondition, noting the accounts step "needs several states side by side anyway".

The options were: keep one process per account and add nothing; an in-app picker that only launches or focuses ADR 0030 instances; or several accounts in one window, each its own live session, switched in place by generalising ADR 0041's `LoadedOrgs` to independent sessions.

## Decision

- Several accounts run side by side **in one window and one process**. Each is a full, independent identity — its own sign-in browser profile, cache, sync engine and presence link — not a tenant on a shared session as a guest org is.
- The window shows one account at a time and switches **in place**; the others stay loaded and keep syncing behind it, as loaded guest orgs do. A `LoadedAccounts` generalises `LoadedOrgs`: one `AppState` per account, one shown, unread counts, toasts and the one-call-at-a-time rule shared across them.
- Each account carries its own `TeamsContext`, so a Teams Free account and work accounts coexist.
- A **sidebar account switcher** lists the accounts with per-account unread counts and sign-in state; picking one switches the window to it. This is the account picker the ROADMAP lists as missing.
- Accounts are **added one at a time**: name it, pick its context, sign it in through its own browser profile, then add the next. No batch import.
- **Migration**: the context configured today becomes the first account and keeps the current cache and browser-profile names, so a single-account install changes nothing on upgrade. Later accounts get `cache-<account>.sqlite3` and their own profile folder.
- This **complements ADR 0030**, it does not replace it: `--account` stays for anyone who wants whole-process isolation (separate tray and autostart, a support bundle that cannot mix accounts). The in-window model is the everyday way to hold several accounts.
- The **first increment covers chat, channels, activity and switching**. Calls stay one-at-a-time across accounts (the account holding a call behaves as ADR 0041 describes for orgs); per-account MCP/agents and per-account call registration follow.

## Consequences

- Switching is instant and finds each account's chat, scroll position and drafts, as ADR 0041 does for orgs. One window, tray and process hold all accounts.
- The cost is one browser profile, sign-in session, engine, realtime socket and presence link **per signed-in account** in a single process — heavier than guest orgs, which share the home session, but separate logins require it.
- Open, and the first build step: confirm several managed browser profiles (WebView2 user-data folders, one debug port each as ADR 0030 already allocates per account) run concurrently in one process on Windows.
- App settings (appearance, language, notifications, window bounds, MCP) stay shared, read from the first account's cache as ADR 0041 does for orgs; each account's own data (chats, folders, sync state) stays in its cache.
- Unread counts, toasts that name the account, and the account menu extend ADR 0041's org machinery to accounts. Sign-out removes one account's session and cache and leaves the others running (extends ADR 0029).
- Calls: one at a time across accounts; which account keeps the call registration, and whether a non-first account can receive calls, is left to the calls increment.
- MCP/agents stay with one account (as they stay with the home org in ADR 0041) until the agents increment; a second account's MCP needs its own port, as ADR 0030 notes.
- Not doing: batch import, per-account app settings, per-account MCP in the first increment, and any change to ADR 0030's process model. The single-instance lock, data folder and tray stay per process.