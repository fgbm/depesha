//! The calendar folders of an Exchange mailbox and their meetings, through EWS.

use std::collections::HashSet;

use chrono::{DateTime, Datelike, Timelike, Utc};
use depesha_core::calendar::{Party, Wall};
use depesha_core::ews::{Session, child, escape, parse, single, text};
use depesha_core::{Error, Result, mailbox_tag};
use roxmltree::Node;

use crate::caldav::Calendar;
use crate::{Event, Mine};

const FOLDER_SHAPE: &str = r#"<m:FolderShape><t:BaseShape>IdOnly</t:BaseShape><t:AdditionalProperties><t:FieldURI FieldURI="folder:DisplayName"/></t:AdditionalProperties></m:FolderShape>"#;

const FIELDS: [&str; 9] = [
    "item:Subject",
    "calendar:Start",
    "calendar:End",
    "calendar:IsAllDayEvent",
    "calendar:Location",
    "calendar:Organizer",
    "calendar:MyResponseType",
    "calendar:IsCancelled",
    "calendar:UID",
];

/// The calendar folders of the mailbox: the default one first, then the others in the server's
/// order, without those in Deleted Items. `href` holds the folder's EWS id.
pub async fn calendars(s: &mut Session) -> Result<Vec<Calendar>> {
    let get = format!(
        r#"<m:GetFolder>{FOLDER_SHAPE}<m:FolderIds><t:DistinguishedFolderId Id="calendar"/></m:FolderIds></m:GetFolder>"#
    );
    let text_ = s.call(&get).await?;
    let doc = parse(&text_)?;
    let default = child(single(&doc)?, "Folders")
        .and_then(|list| folders(list).into_iter().next())
        .ok_or_else(|| Error::Protocol("GetFolder without the calendar".into()))?;
    let found = find_calendars(s, "msgfolderroot").await?;
    let deleted: HashSet<String> = find_calendars(s, "deleteditems")
        .await?
        .into_iter()
        .map(|c| c.href)
        .collect();
    let others: Vec<Calendar> = found
        .into_iter()
        .filter(|c| c.href != default.href && !deleted.contains(&c.href))
        .collect();
    Ok(std::iter::once(default).chain(others).collect())
}

// `IsEqualTo` leaves out the calendars of other classes, such as `IPF.Appointment.Birthday`.
async fn find_calendars(s: &mut Session, parent: &str) -> Result<Vec<Calendar>> {
    let body = format!(
        r#"<m:FindFolder Traversal="Deep">{FOLDER_SHAPE}<m:Restriction><t:IsEqualTo><t:FieldURI FieldURI="folder:FolderClass"/><t:FieldURIOrConstant><t:Constant Value="IPF.Appointment"/></t:FieldURIOrConstant></t:IsEqualTo></m:Restriction><m:ParentFolderIds><t:DistinguishedFolderId Id="{parent}"/></m:ParentFolderIds></m:FindFolder>"#
    );
    let text_ = s.call(&body).await?;
    let doc = parse(&text_)?;
    let root = whole_root(single(&doc)?, "FindFolder")?;
    Ok(child(root, "Folders").map(folders).unwrap_or_default())
}

// Exchange gives a calendar folder as `CalendarFolder`, so any element counts. A folder without
// its id is left out.
fn folders(list: Node<'_, '_>) -> Vec<Calendar> {
    list.children()
        .filter(Node::is_element)
        .filter_map(|f| {
            Some(Calendar {
                href: child(f, "FolderId")?.attribute("Id")?.to_owned(),
                name: text(f, "DisplayName").unwrap_or_default().trim().to_owned(),
                color: None,
                ctag: None,
            })
        })
        .collect()
}

// An answer cut short would hide meetings or calendars without a word.
fn whole_root<'a, 'i>(resp: Node<'a, 'i>, op: &str) -> Result<Node<'a, 'i>> {
    let root = child(resp, "RootFolder").ok_or_else(|| Error::Protocol(format!("{op} without RootFolder")))?;
    if root
        .attribute("IncludesLastItemInRange")
        .is_some_and(|last| matches!(last.trim(), "false" | "0"))
    {
        return Err(Error::Protocol(format!("the answer to {op} is cut short")));
    }
    Ok(root)
}

/// The meetings of the calendar folder `calendar` (its EWS id) between `from` and `to`. Exchange
/// expands a repeated meeting in a `CalendarView` itself: each occurrence comes as an item of its own.
pub async fn events(
    s: &mut Session,
    account_id: &str,
    calendar: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<Vec<Event>> {
    let text_ = s.call(&find_body(calendar, from, to)).await?;
    let doc = parse(&text_)?;
    let root = whole_root(single(&doc)?, "FindItem")?;
    let items = child(root, "Items").ok_or_else(|| Error::Protocol("FindItem without Items".into()))?;
    let mut skipped = 0_usize;
    let events = items
        .children()
        .filter(Node::is_element)
        .filter_map(|it| {
            let e = event(it, account_id, calendar);
            skipped += usize::from(e.is_none());
            e
        })
        .collect();
    if skipped > 0 {
        tracing::debug!(
            account = %mailbox_tag(account_id),
            "calendar: {skipped} items without an id or readable times left out"
        );
    }
    Ok(events)
}

fn find_body(calendar: &str, from: DateTime<Utc>, to: DateTime<Utc>) -> String {
    let fields: String = FIELDS
        .iter()
        .map(|uri| format!(r#"<t:FieldURI FieldURI="{uri}"/>"#))
        .collect();
    let time = "%Y-%m-%dT%H:%M:%SZ";
    format!(
        r#"<m:FindItem Traversal="Shallow"><m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:AdditionalProperties>{fields}</t:AdditionalProperties></m:ItemShape><m:CalendarView StartDate="{}" EndDate="{}"/><m:ParentFolderIds><t:FolderId Id="{}"/></m:ParentFolderIds></m:FindItem>"#,
        from.format(time),
        to.format(time),
        escape(calendar),
    )
}

// An item without an id or its times is left out.
fn event(it: Node<'_, '_>, account_id: &str, calendar: &str) -> Option<Event> {
    let item_id = child(it, "ItemId")?;
    let id = item_id.attribute("Id")?.to_owned();
    // An all-day meeting comes as the UTC instants of the mailbox's midnights, so its walls are
    // instants like any other and only `Event::all_day` marks it. The interface takes the local
    // midnight nearest to the start and the one nearest to the end as its days.
    let all_day = text(it, "IsAllDayEvent").is_some_and(boolean);
    let start = wall(text(it, "Start")?)?;
    let end = wall(text(it, "End")?)?;
    Some(Event {
        account_id: account_id.to_owned(),
        id,
        change_key: item_id.attribute("ChangeKey").map(str::to_owned),
        uid: filled(it, "UID"),
        title: text(it, "Subject").unwrap_or_default().to_owned(),
        start,
        end,
        all_day,
        location: filled(it, "Location"),
        organizer: child(it, "Organizer").and_then(party),
        mine: mine(text(it, "MyResponseType").unwrap_or_default()),
        cancelled: text(it, "IsCancelled").is_some_and(boolean),
        calendar: Some(calendar.to_owned()),
    })
}

// `xs:boolean`.
fn boolean(s: &str) -> bool {
    matches!(s.trim(), "true" | "1")
}

fn filled(it: Node<'_, '_>, name: &str) -> Option<String> {
    text(it, name)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn wall(s: &str) -> Option<Wall> {
    let t = DateTime::parse_from_rfc3339(s.trim()).ok()?.with_timezone(&Utc);
    Some(Wall {
        year: t.year(),
        month: t.month(),
        day: t.day(),
        hour: t.hour(),
        minute: t.minute(),
        all_day: false,
        zone: Some("UTC".into()),
        offset: Some(0),
    })
}

// An address of another routing than SMTP (`EX`, an X.500 name inside Exchange) is no address
// to show or write to, so only the name is kept.
fn party(organizer: Node<'_, '_>) -> Option<Party> {
    let mb = child(organizer, "Mailbox")?;
    let name = text(mb, "Name").unwrap_or_default().trim().to_owned();
    let smtp = text(mb, "RoutingType").is_none_or(|r| r.trim().eq_ignore_ascii_case("SMTP"));
    let email = match text(mb, "EmailAddress") {
        Some(e) if smtp => e.trim().to_owned(),
        _ => String::new(),
    };
    (!name.is_empty() || !email.is_empty()).then_some(Party { name, email })
}

fn mine(response: &str) -> Mine {
    match response.trim() {
        "Organizer" => Mine::Organizer,
        "NoResponseReceived" => Mine::Unanswered,
        "Accept" => Mine::Accepted,
        "Tentative" => Mine::Tentative,
        "Decline" => Mine::Declined,
        _ => Mine::Unknown,
    }
}
