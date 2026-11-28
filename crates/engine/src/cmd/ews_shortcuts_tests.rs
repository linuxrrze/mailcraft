// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! The calendars Outlook lists as shared with an Exchange server account's owner (its navigation
//! shortcuts), as the engine takes them in: added unticked under Shared Calendars, never again
//! once the owner removed one, and gone again when Outlook's list no longer has them.

use mailcraft_model::sync::{EwsDirectoryResult, EwsSharedCalendar, EwsSharedCalendars};
use serde_json::json;

use super::*;

const ME: &str = "ada@example.org";

fn session() -> (Session, Id) {
    let mut s = Session::empty();
    let added =
        s.run("account.add", &json!({"email": ME, "kind": "exchange", "ews": {"url": "https://exchange.example.org/EWS/Exchange.asmx"}})).unwrap();
    (s, added["id"].as_u64().unwrap())
}

fn found(account: Id, people: &[(&str, &str)], complete: bool) -> EwsDirectoryResult {
    EwsDirectoryResult {
        account,
        email: ME.into(),
        shared_calendars: Some(EwsSharedCalendars {
            calendars: people.iter().map(|(address, name)| EwsSharedCalendar { address: (*address).into(), name: (*name).into() }).collect(),
            complete,
        }),
        ..Default::default()
    }
}

fn opened(s: &Session, account: Id) -> Vec<(String, String, bool, bool)> {
    s.mailbox.account(account).unwrap().opened_calendars.iter().map(|o| (o.address.clone(), o.name.clone(), o.ticked, o.shortcut)).collect()
}

#[test]
fn a_calendar_outlook_lists_as_shared_is_added_unticked_and_once() {
    let (mut s, account) = session();
    let answer = apply_ews_directory(&mut s, &found(account, &[("cy@example.org", "Cy Lumen"), (ME, "Me"), ("not an address", "X")], true)).unwrap();
    assert_eq!(answer["sharedCalendarsAdded"], 1);
    assert_eq!(opened(&s, account), vec![("cy@example.org".into(), "Cy Lumen".into(), false, true)]);
    // Again: nothing more.
    let answer = apply_ews_directory(&mut s, &found(account, &[("CY@example.org", "Cy")], true)).unwrap();
    assert_eq!(answer["sharedCalendarsAdded"], 0);
    assert_eq!(opened(&s, account).len(), 1);
}

#[test]
fn one_the_owner_removed_is_not_added_again_until_they_open_it() {
    let (mut s, account) = session();
    apply_ews_directory(&mut s, &found(account, &[("cy@example.org", "Cy")], true)).unwrap();
    s.run("calendar.removeShared", &json!({"address": "cy@example.org"})).unwrap();
    apply_ews_directory(&mut s, &found(account, &[("cy@example.org", "Cy")], true)).unwrap();
    assert!(opened(&s, account).is_empty(), "removed here, it stays removed");
    // Opened by the owner: theirs, and not taken away when Outlook's list doesn't have it.
    s.run("calendar.openShared", &json!({"address": "cy@example.org", "account": account})).unwrap();
    assert!(s.mailbox.account(account).unwrap().dismissed_shortcuts.is_empty());
    apply_ews_directory(&mut s, &found(account, &[], true)).unwrap();
    assert_eq!(opened(&s, account), vec![("cy@example.org".into(), "cy@example.org".into(), true, false)]);
}

#[test]
fn one_outlook_no_longer_lists_goes_only_when_the_list_is_whole() {
    let (mut s, account) = session();
    apply_ews_directory(&mut s, &found(account, &[("cy@example.org", "Cy"), ("dee@example.org", "Dee")], true)).unwrap();
    // A list that couldn't be read whole takes nothing away.
    apply_ews_directory(&mut s, &found(account, &[("dee@example.org", "Dee")], false)).unwrap();
    assert_eq!(opened(&s, account).len(), 2);
    let answer = apply_ews_directory(&mut s, &found(account, &[("dee@example.org", "Dee")], true)).unwrap();
    assert_eq!(answer["sharedCalendarsRemoved"], 1);
    assert_eq!(opened(&s, account), vec![("dee@example.org".into(), "Dee".into(), false, true)]);
}

#[test]
fn a_shortcut_doesnt_add_past_the_limit_or_for_another_kind_of_account() {
    let (mut s, account) = session();
    let many: Vec<(String, String)> =
        (0..mailcraft_model::MAX_OPENED_CALENDARS + 20).map(|n| (format!("p{n}@example.org"), format!("P{n}"))).collect();
    let many: Vec<(&str, &str)> = many.iter().map(|(a, n)| (a.as_str(), n.as_str())).collect();
    apply_ews_directory(&mut s, &found(account, &many, true)).unwrap();
    assert_eq!(opened(&s, account).len(), mailcraft_model::MAX_OPENED_CALENDARS);
    // Not an Exchange server account: nothing.
    let mut s = Session::empty();
    let other = s.run("account.add", &json!({"email": "bo@example.org", "kind": "imap", "imap": {"host": "imap.example.org"}})).unwrap()["id"]
        .as_u64()
        .unwrap();
    assert_eq!(
        crate::cmd::calendar_opened::from_shortcuts(&mut s, other, &found(other, &[("cy@example.org", "Cy")], true).shared_calendars.unwrap()),
        (0, 0)
    );
}

fn calendars(
    account: Id,
    calendars: Vec<mailcraft_model::remote::RemoteCalendar>,
    refused: &[(&str, mailcraft_model::remote::OpenedWhy)],
) -> EwsDirectoryResult {
    EwsDirectoryResult {
        account,
        email: ME.into(),
        calendars: Some(mailcraft_model::remote::CalendarsDownload {
            account,
            email: ME.into(),
            complete: true,
            calendars,
            refused: refused.iter().map(|(address, why)| mailcraft_model::remote::OpenedRefusal { address: (*address).into(), why: *why }).collect(),
        }),
        ..Default::default()
    }
}

fn remote(id: &str, name: &str, main: bool, owner: Option<&str>) -> mailcraft_model::remote::RemoteCalendar {
    mailcraft_model::remote::RemoteCalendar {
        id: id.into(),
        name: name.into(),
        main,
        rights: mailcraft_model::Rights::Edit,
        owner: owner.map(|a| mailcraft_model::CalendarOwner { address: a.into(), name: a.into() }),
        ..Default::default()
    }
}

fn names(s: &Session, account: Id) -> Vec<String> {
    let mut names: Vec<String> = s.mailbox.calendars.iter().filter(|c| c.origin.account == account).map(|c| c.name.clone()).collect();
    names.sort();
    names
}

/// A person's calendar that couldn't be read this time says nothing about the account's own list:
/// a folder of the account's that the server no longer lists still goes, and what was read of that
/// person's before stays.
#[test]
fn a_shared_calendar_that_fails_neither_blocks_the_own_list_nor_loses_what_was_read() {
    use mailcraft_model::remote::OpenedWhy;
    let (mut s, account) = session();
    let first =
        vec![remote("main", "", true, None), remote("unnamed", "Unbenannt", false, None), remote("bo-team", "Team", false, Some("bo@example.org"))];
    apply_ews_directory(&mut s, &calendars(account, first, &[])).unwrap();
    assert_eq!(names(&s, account).len(), 3);
    // The next run: the hidden folder isn't listed any more, and bo's calendars couldn't be read.
    apply_ews_directory(&mut s, &calendars(account, vec![remote("main", "", true, None)], &[("bo@example.org", OpenedWhy::NoRights)])).unwrap();
    let left = names(&s, account);
    assert!(!left.contains(&"Unbenannt".to_string()), "{left:?}");
    assert!(left.contains(&"Team".to_string()), "{left:?}");
}

/// A calendar Outlook lists that can't be read is taken off the list and not added again every
/// run (unless nothing is known: the server couldn't be asked).
#[test]
fn a_shortcut_calendar_that_cant_be_read_is_dropped_and_not_added_again() {
    use mailcraft_model::remote::OpenedWhy;
    let (mut s, account) = session();
    apply_ews_directory(&mut s, &found(account, &[("cy@example.org", "Cy"), ("dee@example.org", "Dee")], true)).unwrap();
    let main = vec![remote("main", "", true, None)];
    apply_ews_directory(
        &mut s,
        &calendars(account, main.clone(), &[("cy@example.org", OpenedWhy::NoRights), ("dee@example.org", OpenedWhy::Unreachable)]),
    )
    .unwrap();
    assert!(opened(&s, account).is_empty());
    // Not the owner's removal: nothing of it goes into the file, and a new start tries again.
    let a = s.mailbox.account(account).unwrap();
    assert!(a.dismissed_shortcuts.is_empty());
    assert_eq!(a.failed_shortcuts, vec!["cy@example.org".to_string()]);
    assert!(!serde_json::to_string(a).unwrap().contains("cy@example.org"));
    // Outlook still lists both: only the one nothing was known of comes back.
    apply_ews_directory(&mut s, &found(account, &[("cy@example.org", "Cy"), ("dee@example.org", "Dee")], true)).unwrap();
    assert_eq!(opened(&s, account).iter().map(|o| o.0.clone()).collect::<Vec<_>>(), vec!["dee@example.org".to_string()]);
}

/// A list an earlier test build kept under `dismissedShortcuts` (which also held calendars that
/// only failed) is let go of; the owner's removals are kept as `removedShortcuts`.
#[test]
fn an_old_dismissed_list_is_let_go_of_and_removals_are_kept() {
    let old: mailcraft_model::Account = serde_json::from_value(json!({"email": ME, "dismissedShortcuts": ["cy@example.org"]})).unwrap();
    assert!(old.dismissed_shortcuts.is_empty());
    let kept: mailcraft_model::Account = serde_json::from_value(json!({"email": ME, "removedShortcuts": ["cy@example.org"]})).unwrap();
    assert_eq!(kept.dismissed_shortcuts, vec!["cy@example.org".to_string()]);
}
