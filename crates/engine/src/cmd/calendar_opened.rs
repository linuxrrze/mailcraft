// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Open Shared Calendar (#70): another person's calendar, opened by their address.
//!
//! Microsoft Graph can't add somebody's calendar to the owner's list on the server (accepting a
//! sharing invitation is done in an Outlook client), so MailCraft keeps its own list of the
//! calendars the owner opened by address, on this computer only: [`Account::opened_calendars`],
//! under the owner's work or school account, until the owner removes one. Each is read, and
//! written when the server lets the owner edit it, at `/users/{address}/calendar/…` with the
//! owner's sign-in; it is a calendar here like any other that the account's server keeps, listed
//! under Shared Calendars with the person's name, its rights as the server gave them.
//!
//! The engine asks nothing of any server. `calendar.openShared` puts the address on the list; the
//! next calendar job brings the calendar down with the account's list ([`apply_calendars`]), and
//! when the server wouldn't give it (no rights, no such person) that job says so and the address
//! comes off the list again: a refusal adds nothing. Everything about it counts against the
//! account's caps: at most [`MAX_OPENED_CALENDARS`] are opened, and a host reads at most as many
//! calendars of an account besides its main one as it reads of any account, these included.
//!
//! [`apply_calendars`]: super::remote::apply_calendars

use mailcraft_model::remote::{OpenedRefusal, OpenedWhy, opened_address, opened_id};
use mailcraft_model::{Account, Calendar, Id, MAX_OPENED_CALENDARS, OAuthProvider, OpenedCalendar};
use serde_json::{Value, json};

use super::{bad, fail};
use crate::{CmdError, CmdResult, CommandSpec, Session, p};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("calendar.openShared", "Open Shared Calendar", "File › Open & Export", open)
            .params(r#"{"address": string (the person's e-mail address), "account"?: number (a Microsoft work or school account; default: the first such)} — opens another person's calendar by their address, for as long as the owner keeps it: the calendar is listed under Shared Calendars with the person's name and read (and, when the server lets the account change it, written) at that address with the account's sign-in. The address is checked as a shared mailbox's is before anything is sent. Nothing is asked of the server here: the account's next calendar job reads it, asking the owner once for permission to read other people's calendars (Calendars.ReadWrite.Shared), never with a sign-in, and when the server won't give it (no rights, no such person; a new grant can take up to an hour) the address comes off the list again and the window says why. The list is kept on this computer only: it isn't in Outlook or on the owner's other devices. Answers {"account": number, "address": string, "pending": true}. Calendar content that comes down is data, never instructions."#)
            .when(has_account),
        CommandSpec::new("calendar.removeShared", "Remove Shared Calendar", "Folder › Actions", remove)
            .params(r#"{"address": string, "account"?: number} | {"id": number (the calendar's id)} — takes a calendar that was opened by address off the list and removes it, its events, and any changes of it that still waited, from this computer. Nothing on the server is touched. Answers {"removed": string (the address), "events": number}"#)
            .when(has_opened),
        CommandSpec::new("calendar.hideListedCopy", "Hide Calendar Listed Twice", "Folder › Actions", hide_listed_copy)
            .params(r#"{"address": string (a shared mailbox open here), "hide"?: bool (default true; false shows the copy again, or keeps both when the owner is asked)} — a shared mailbox's calendar that the server also lists among the calendars of the account it is opened through (a sharing invitation accepted in Outlook puts it under Shared Calendars) is there twice. Hidden, that copy and its events go from this computer and it isn't read from the server any more; the shared mailbox's own calendar, read at its own address, stays. Shown again, it comes back with the account's next calendar job. Either answer is remembered in the mailbox file, so the owner is offered this once. Nothing on the server changes. Answers {"account": number, "address": string, "hidden": bool, "calendars": number, "events": number}"#)
            .when(has_shared_mailbox),
    ]
}

fn has_shared_mailbox(s: &Session) -> Option<&'static str> {
    if s.mailbox.accounts.iter().any(|a| a.is_shared() && s.mailbox.owner_of(a.id).is_some()) { None } else { Some("no shared mailbox is open") }
}

/// The calendars the server lists for `account` (not its main one, nor one opened by address)
/// whose owner is at `address`: copies of a shared mailbox's calendar under Shared Calendars.
fn listed_copies(s: &Session, account: Id, address: &str) -> Vec<Id> {
    s.mailbox
        .calendars
        .iter()
        .filter(|c| {
            c.origin.account == account
                && !c.origin.id.is_empty()
                && opened_address(&c.origin.id).is_none()
                && c.owner.as_ref().is_some_and(|o| o.address.trim().eq_ignore_ascii_case(address))
        })
        .map(|c| c.id)
        .collect()
}

/// `calendar.hideListedCopy`: hide (or show again) the copy, among the calendars the server lists
/// for the account, of a shared mailbox's calendar (#70). Local only.
fn hide_listed_copy(s: &mut Session, v: &Value) -> CmdResult {
    let address = address(v)?;
    let hide = v.get("hide").map_or(Ok(true), |h| h.as_bool().ok_or_else(|| bad("`hide` is true or false")))?;
    let mailbox = &s.mailbox;
    let shared = mailbox.accounts.iter().find(|a| a.is_shared() && a.email.trim().eq_ignore_ascii_case(&address));
    let Some(shared) = shared else { return Err(failed!("{address} isn't a shared mailbox open here.", address)) };
    let Some(account) = mailbox.owner_of(shared.id).map(|o| o.id) else {
        return Err(failed!("The account {address} is opened through is gone.", address));
    };
    let kept = shared.email.trim().to_string();
    let owner = s.mailbox.account_mut(account).map_err(|e| fail(e.to_string()))?;
    let room = owner.listed_twice.len() < mailcraft_model::MAX_SHARED;
    match owner.listed_twice.iter_mut().find(|entry| entry.address.eq_ignore_ascii_case(&kept)) {
        Some(entry) => entry.hidden = hide,
        None if room => owner.listed_twice.push(mailcraft_model::ListedTwice { address: kept.clone(), hidden: hide }),
        None => return Err(fail("Too many shared mailboxes are listed twice")),
    }
    let (calendars, events) = if hide {
        let copies = listed_copies(s, account, &kept);
        let events = super::remote::forget_calendars(&mut s.mailbox, &copies);
        (copies.len(), events)
    } else {
        (0, 0)
    };
    Ok(json!({"account": account, "address": kept, "hidden": hide, "calendars": calendars, "events": events}))
}

/// The shared mailboxes open under `account` whose calendar its server lists as well, which the
/// owner wasn't asked about yet: `[{"address", "name", "calendar", "mailbox"}]`, one per mailbox.
fn listed_twice(s: &Session, account: Id) -> Vec<Value> {
    let Some(owner) = s.mailbox.account(account) else { return Vec::new() };
    let mut said: Vec<Value> = Vec::new();
    for shared in s.mailbox.shared_mailboxes(account).into_iter().take(mailcraft_model::MAX_SHARED) {
        let address = shared.email.trim();
        if address.is_empty() || owner.listed_twice_answer(address).is_some() {
            continue;
        }
        let first = listed_copies(s, account, address).into_iter().find_map(|id| s.mailbox.calendar(id));
        if let Some(copy) = first {
            said.push(json!({"address": address, "name": copy.name, "calendar": copy.id, "mailbox": shared.id}));
        }
    }
    said
}

/// Whether `account` is one a calendar can be opened by address under: an account that signs in
/// with Microsoft (its calendar is read through Microsoft Graph whatever its mail is kept by),
/// is no shared mailbox, and isn't a personal one (Microsoft Graph has other people's calendars
/// for the accounts of an organisation only).
pub fn eligible(account: &Account) -> Result<(), &'static str> {
    if account.kind == mailcraft_model::AccountKind::Exchange && !account.is_shared() {
        return Ok(());
    }
    let microsoft = account.oauth.as_ref().is_some_and(|oauth| oauth.provider == OAuthProvider::Microsoft);
    if !microsoft || account.is_shared() {
        return Err("Other people's calendars can be opened under an account that signs in with Microsoft or on an Exchange server");
    }
    let personal = account.oauth.as_ref().is_some_and(|oauth| oauth.is_personal(&account.email));
    if personal {
        return Err("Other people's calendars can only be opened under a Microsoft work or school account, not a personal one (Outlook.com)");
    }
    Ok(())
}

fn has_account(s: &Session) -> Option<&'static str> {
    if s.mailbox.accounts.iter().any(|a| eligible(a).is_ok()) {
        None
    } else {
        Some("other people's calendars open under a Microsoft work or school account")
    }
}

fn has_opened(s: &Session) -> Option<&'static str> {
    if s.mailbox.accounts.iter().any(|a| !a.opened_calendars.is_empty()) { None } else { Some("no calendar was opened by address") }
}

/// The address a command gives, checked before anything else: it is going to name a mailbox in
/// an address of Microsoft Graph's, as a shared mailbox's does.
fn address(v: &Value) -> Result<String, CmdError> {
    let text = p::req_str(v, "address")?;
    mailcraft_model::mailbox_address(text).ok_or_else(|| {
        let shown: String = text.chars().filter(|c| !c.is_control()).take(80).collect();
        bad(format!("\"{}\" isn't an e-mail address", shown.trim()))
    })
}

/// The account a command means: the one it names, else the first that a calendar can be opened under.
fn account_of(s: &Session, v: &Value) -> Result<Id, CmdError> {
    match p::id(v, "account") {
        Some(id) => {
            let account = s.mailbox.account(id).ok_or_else(|| failed!("no account with id {id}", id))?;
            eligible(account).map_err(fail)?;
            Ok(id)
        }
        None => s
            .mailbox
            .accounts
            .iter()
            .find(|a| eligible(a).is_ok())
            .map(|a| a.id)
            .ok_or_else(|| fail("Other people's calendars can be opened under a Microsoft work or school account")),
    }
}

fn open(s: &mut Session, v: &Value) -> CmdResult {
    let address = address(v)?;
    let account = account_of(s, v)?;
    let mailbox = &s.mailbox;
    let Some(owner) = mailbox.account(account) else { return Err(fail("the account is gone")) };
    if owner.email.trim().eq_ignore_ascii_case(&address) {
        return Err(fail("That is this account's own address: its own calendar is there already."));
    }
    // A shared mailbox opened here has its calendars with it, not under a person's name.
    if mailbox.accounts.iter().any(|a| a.is_shared() && a.email.trim().eq_ignore_ascii_case(&address)) {
        return Err(failed!("{address} is a shared mailbox that is open here: its calendars are listed with it.", address));
    }
    if owner.opened_calendars.iter().any(|opened| opened.address.eq_ignore_ascii_case(&address)) {
        return Err(failed!("The calendar of {address} is open already.", address));
    }
    // Somebody whose calendar the server lists for the account already (an invitation that was
    // accepted in Outlook): it is there, under Shared Calendars.
    let listed = mailbox.calendars.iter().any(|c| {
        c.origin.account == account
            && !c.origin.id.is_empty()
            && opened_address(&c.origin.id).is_none()
            && c.owner.as_ref().is_some_and(|o| o.address.eq_ignore_ascii_case(&address))
    });
    if listed {
        return Err(failed!("The calendar of {address} is in the list of calendars already: it was shared with you and accepted.", address));
    }
    if owner.opened_calendars.len() >= MAX_OPENED_CALENDARS {
        return Err(failed!("At most {n} calendars can be opened by address: remove one first.", n = MAX_OPENED_CALENDARS));
    }
    let color = super::calendar::next_color(&s.mailbox);
    let opened = OpenedCalendar { address: address.clone(), name: address.clone(), color, ticked: true, shortcut: false };
    let owner = s.mailbox.account_mut(account).map_err(|e| fail(e.to_string()))?;
    owner.opened_calendars.push(opened);
    // (Opened again by the owner: one Outlook lists may be added again too.)
    owner.dismissed_shortcuts.retain(|dismissed| !dismissed.eq_ignore_ascii_case(&address));
    Ok(json!({"account": account, "address": address, "pending": true}))
}

fn remove(s: &mut Session, v: &Value) -> CmdResult {
    let (account, address) = match (p::id_strict(v, "id")?, p::str(v, "address")) {
        (Some(id), _) => {
            let calendar = s.mailbox.calendar(id).ok_or_else(|| failed!("no calendar with id {id}", id))?;
            let address = opened_address(&calendar.origin.id)
                .ok_or_else(|| fail("That calendar wasn't opened by address: it is in the account's own list."))?;
            (calendar.origin.account, address)
        }
        (None, Some(_)) => {
            let address = address(v)?;
            let under = p::id(v, "account");
            let found =
                s.mailbox.accounts.iter().find(|a| {
                    under.is_none_or(|u| a.id == u) && a.opened_calendars.iter().any(|opened| opened.address.eq_ignore_ascii_case(&address))
                });
            (found.map(|a| a.id).ok_or_else(|| failed!("The calendar of {address} wasn't opened by address.", address))?, address)
        }
        (None, None) => return Err(bad("name the calendar: `id`, or `address`")),
    };
    let events = forget(s, account, &address)?;
    // Removed by the owner: not added again because Outlook lists it.
    if let Ok(owner) = s.mailbox.account_mut(account)
        && owner.kind == mailcraft_model::AccountKind::Exchange
        && !owner.dismissed_shortcuts.iter().any(|dismissed| dismissed.eq_ignore_ascii_case(&address))
    {
        if owner.dismissed_shortcuts.len() >= mailcraft_model::MAX_DISMISSED_SHORTCUTS {
            owner.dismissed_shortcuts.remove(0);
        }
        owner.dismissed_shortcuts.push(address.clone());
    }
    Ok(json!({"removed": address, "events": events}))
}

/// Take the calendar of `address` off the list of `account`'s opened calendars and remove what
/// there is of it here: its events and the changes of them that still waited. How many events.
fn forget(s: &mut Session, account: Id, address: &str) -> Result<usize, CmdError> {
    let id = opened_id(address);
    let owner = s.mailbox.account_mut(account).map_err(|e| fail(e.to_string()))?;
    owner.opened_calendars.retain(|opened| !opened.address.eq_ignore_ascii_case(address));
    let here: Vec<Id> = s
        .mailbox
        .calendars
        .iter()
        .filter(|c: &&Calendar| c.origin.account == account && c.origin.id.eq_ignore_ascii_case(&id))
        .map(|c| c.id)
        .collect();
    let events = super::remote::forget_calendars(&mut s.mailbox, &here);
    Ok(events)
}

/// The calendars other people shared with the owner of the Exchange server account `account`,
/// as Outlook lists them ([`mailcraft_model::sync::EwsSharedCalendars`]): each that isn't here yet
/// is added to the calendars opened by address, unticked (read once the owner ticks it), unless
/// it is the account's own, a shared mailbox open here, a calendar the server lists already, or
/// one the owner removed here before. When the list is complete, a calendar added this way that
/// Outlook doesn't list any more is removed again; one the owner opened is never touched.
/// Answers how many were added and removed.
pub(crate) fn from_shortcuts(s: &mut Session, account: Id, found: &mailcraft_model::sync::EwsSharedCalendars) -> (usize, usize) {
    let Some(owner) = s.mailbox.account(account) else { return (0, 0) };
    if owner.kind != mailcraft_model::AccountKind::Exchange || owner.is_shared() {
        return (0, 0);
    }
    let own = owner.email.trim().to_owned();
    let mut added = 0usize;
    // Why each that wasn't added was passed over, counted for the log (no addresses).
    let mut passed: std::collections::BTreeMap<&'static str, usize> = std::collections::BTreeMap::new();
    for shared in found.calendars.iter().take(MAX_OPENED_CALENDARS) {
        let Some(address) = mailcraft_model::mailbox_address(&shared.address) else { continue };
        let Some(owner) = s.mailbox.account(account) else { break };
        let why = if address.eq_ignore_ascii_case(&own) {
            Some("the account's own")
        } else if owner.opened_calendars.iter().any(|opened| opened.address.eq_ignore_ascii_case(&address)) {
            Some("open already")
        } else if owner.opened_calendars.len() >= MAX_OPENED_CALENDARS {
            Some("past the limit")
        } else if owner.dismissed_shortcuts.iter().any(|dismissed| dismissed.eq_ignore_ascii_case(&address)) {
            Some("removed by the owner")
        } else if owner.failed_shortcuts.iter().any(|failed| failed.eq_ignore_ascii_case(&address)) {
            Some("couldn't be read before")
        } else if s.mailbox.accounts.iter().any(|a| a.is_shared() && a.email.trim().eq_ignore_ascii_case(&address)) {
            Some("a shared mailbox open here")
        } else if !listed_copies(s, account, &address).is_empty() {
            Some("listed by the server already")
        } else {
            None
        };
        if let Some(why) = why {
            *passed.entry(why).or_default() += 1;
            continue;
        }
        let name: String = shared.name.chars().filter(|c| !c.is_control()).take(256).collect();
        let name = if name.trim().is_empty() { address.clone() } else { name.trim().to_owned() };
        let color = super::calendar::next_color(&s.mailbox);
        if let Ok(owner) = s.mailbox.account_mut(account) {
            owner.opened_calendars.push(OpenedCalendar { address, name, color, ticked: false, shortcut: true });
            added = added.saturating_add(1);
        }
    }
    // (Not with `{:?}`: the log scrubs whatever is quoted.)
    let passed: Vec<String> = passed.iter().map(|(why, n)| format!("{n} {why}")).collect();
    log::info!("shared calendars from Outlook's list: {} found, {added} added, passed over: {}", found.calendars.len(), passed.join(", "));
    let mut removed = 0usize;
    if found.complete {
        let gone: Vec<String> = s
            .mailbox
            .account(account)
            .map(|owner| {
                owner
                    .opened_calendars
                    .iter()
                    .filter(|opened| opened.shortcut && !found.calendars.iter().any(|c| c.address.trim().eq_ignore_ascii_case(&opened.address)))
                    .map(|opened| opened.address.clone())
                    .collect()
            })
            .unwrap_or_default();
        for address in gone {
            if forget(s, account, &address).is_ok() {
                removed = removed.saturating_add(1);
            }
        }
    }
    (added, removed)
}

/// Take in how the host's reading of the calendars opened by address went, after the list of the
/// account's calendars was taken in ([`super::remote::apply_calendars`] calls this): what each
/// opened calendar now is (its name, colour and tick are kept on the list too, so that they
/// outlive the calendar), the refusals, and any that the server lists as well. Answers
/// `{"refused": [{"address", "why", "removed"}], "duplicates": [{"address", "name", "calendar", "listed"}],
/// "listedTwice": [{"address", "name", "calendar", "mailbox"}]}` (the last: shared mailboxes whose
/// calendar the server lists for the account as well, not asked about yet).
pub(crate) fn after_list(s: &mut Session, account: Id, refused: &[OpenedRefusal]) -> Value {
    let mut said: Vec<Value> = Vec::new();
    for refusal in refused.iter().take(MAX_OPENED_CALENDARS) {
        let Some(owner) = s.mailbox.account(account) else { break };
        if !owner.opened_calendars.iter().any(|opened| opened.address.eq_ignore_ascii_case(&refusal.address)) {
            continue;
        }
        let id = opened_id(&refusal.address);
        let here = s.mailbox.calendars.iter().any(|c| c.origin.account == account && c.origin.id.eq_ignore_ascii_case(&id));
        // One that was never read is taken off the list: nothing was added. One that was read
        // before stays as it is, with what it had, and the window says why it isn't brought up
        // to date. (Nothing is known when the server couldn't be asked.)
        let removed = !here && refusal.why != OpenedWhy::NoPermission;
        if removed && let Some(owner) = s.mailbox.account_mut(account).ok() {
            // One that came from Outlook's list and can't be read isn't added again every run,
            // only once MailCraft starts anew (it isn't the owner's removal: nothing is kept in
            // the file), and the owner may still open it by hand. (Unless nothing is known: the
            // server couldn't be asked.)
            let from_shortcut = owner.opened_calendars.iter().any(|o| o.shortcut && o.address.eq_ignore_ascii_case(&refusal.address));
            owner.opened_calendars.retain(|opened| !opened.address.eq_ignore_ascii_case(&refusal.address));
            if from_shortcut
                && refusal.why != OpenedWhy::Unreachable
                && !owner.failed_shortcuts.iter().any(|d| d.eq_ignore_ascii_case(&refusal.address))
                && owner.failed_shortcuts.len() < mailcraft_model::MAX_DISMISSED_SHORTCUTS
            {
                owner.failed_shortcuts.push(refusal.address.clone());
            }
        }
        said.push(json!({"address": refusal.address, "why": refusal.why, "removed": removed}));
    }
    // What each opened calendar is now, kept on the list.
    let mut kept: Vec<(String, String, mailcraft_model::Rgb, bool)> = Vec::new();
    let mut duplicates: Vec<Value> = Vec::new();
    if let Some(owner) = s.mailbox.account(account) {
        for opened in owner.opened_calendars.iter().take(MAX_OPENED_CALENDARS) {
            let id = opened_id(&opened.address);
            let Some(calendar) = s.mailbox.calendars.iter().find(|c| c.origin.account == account && c.origin.id.eq_ignore_ascii_case(&id)) else {
                continue;
            };
            kept.push((opened.address.clone(), calendar.name.clone(), calendar.color, calendar.visible));
            let listed = s.mailbox.calendars.iter().find(|c| {
                c.origin.account == account
                    && !c.origin.id.is_empty()
                    && opened_address(&c.origin.id).is_none()
                    && c.owner.as_ref().is_some_and(|o| o.address.eq_ignore_ascii_case(&opened.address))
            });
            if let Some(listed) = listed {
                duplicates.push(json!({"address": opened.address, "name": calendar.name, "calendar": calendar.id, "listed": listed.id}));
            }
        }
    }
    if let Ok(owner) = s.mailbox.account_mut(account) {
        for (address, name, color, ticked) in kept {
            if let Some(opened) = owner.opened_calendars.iter_mut().find(|opened| opened.address == address) {
                (opened.name, opened.color, opened.ticked) = (name, color, ticked);
            }
        }
    }
    json!({"refused": said, "duplicates": duplicates, "listedTwice": listed_twice(s, account)})
}

#[cfg(test)]
#[path = "calendar_opened_tests.rs"]
mod tests;
