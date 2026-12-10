//! The calendar folders of an Exchange mailbox and their meetings, through EWS.

use std::collections::HashMap;

use chrono::{DateTime, Datelike, Timelike, Utc};
use depesha_core::calendar::{Party, Wall};
use depesha_core::ews::{RawFolder, Session, child, distinguished, escape, folder_tree, parse, single, text};
use depesha_core::{Error, Result, mailbox_tag};
use roxmltree::Node;

use crate::caldav::Calendar;
use crate::{Event, Mine};

// Exactly: `IPF.Appointment.Birthday` and the like are calendars of other kinds.
const CALENDAR_CLASS: &str = "IPF.Appointment";

const FIELDS: [&str; 10] = [
    "item:Subject",
    "calendar:Start",
    "calendar:End",
    "calendar:IsAllDayEvent",
    "calendar:Location",
    "calendar:Organizer",
    "calendar:MyResponseType",
    "calendar:IsCancelled",
    "calendar:AppointmentState",
    "calendar:UID",
];

// PidLidAppointmentSequence (MS-OXPROPS, LID 0x8201, PtypInteger32): the meeting's version. Asked
// as an extended property: `calendar:AppointmentSequenceNumber` is not findable, and Exchange may
// refuse a `FindItem` asking it.
const SEQUENCE_ID: u32 = 0x8201;

// The cancelled bit of `AppointmentState`, a bit set (MS-OXOCAL `asfCanceled`). Exchange may set
// it on a meeting whose `IsCancelled` stays false.
const CANCELLED: u32 = 4;

/// The calendar folders of the mailbox: the default one first, then the others in the server's
/// order, without those in Deleted Items. `href` holds the folder's EWS id.
pub async fn calendars(s: &mut Session) -> Result<Vec<Calendar>> {
    // The requests of the mail's folder list: a server whose mail works lists its calendars too.
    let known = distinguished(s, &["msgfolderroot", "calendar", "deleteditems"]).await?;
    let (Some(root), Some(default)) = (known.get("msgfolderroot"), known.get("calendar")) else {
        return Err(Error::Protocol(
            "GetFolder without the top of the mail or the calendar".into(),
        ));
    };
    let tree = folder_tree(s, root).await?;
    let first = tree
        .iter()
        .find(|f| &f.id == default)
        .ok_or_else(|| Error::Protocol("the calendar is not among the folders of the mail".into()))?;
    let parents: HashMap<&str, &str> = tree.iter().map(|f| (f.id.as_str(), f.parent.as_str())).collect();
    let bin = known.get("deleteditems").map(String::as_str);
    let others = tree.iter().filter(|f| {
        f.id != first.id && f.class == CALENDAR_CLASS && !bin.is_some_and(|bin| inside(&parents, &f.id, bin))
    });
    Ok(std::iter::once(first).chain(others).map(calendar).collect())
}

// Whether a parent of `id` at any depth is `folder`. A loop of parents in a broken answer ends
// after as many steps as there are folders.
fn inside<'a>(parents: &HashMap<&str, &'a str>, mut id: &'a str, folder: &str) -> bool {
    for _ in 0..parents.len() {
        let Some(&parent) = parents.get(id) else {
            return false;
        };
        if parent == folder {
            return true;
        }
        id = parent;
    }
    false
}

fn calendar(f: &RawFolder) -> Calendar {
    Calendar {
        href: f.id.clone(),
        name: f.name.trim().to_owned(),
        color: None,
        ctag: None,
    }
}

// An answer cut short would hide meetings without a word.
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
    let sequence = format!(
        r#"<t:ExtendedFieldURI DistinguishedPropertySetId="Appointment" PropertyId="{SEQUENCE_ID}" PropertyType="Integer"/>"#
    );
    let time = "%Y-%m-%dT%H:%M:%SZ";
    format!(
        r#"<m:FindItem Traversal="Shallow"><m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:AdditionalProperties>{fields}{sequence}</t:AdditionalProperties></m:ItemShape><m:CalendarView StartDate="{}" EndDate="{}"/><m:ParentFolderIds><t:FolderId Id="{}"/></m:ParentFolderIds></m:FindItem>"#,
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
        cancelled: text(it, "IsCancelled").is_some_and(boolean)
            || text(it, "AppointmentState")
                .and_then(|s| s.trim().parse::<u32>().ok())
                .is_some_and(|state| state & CANCELLED != 0),
        calendar: Some(calendar.to_owned()),
        sequence: sequence(it),
    })
}

// Exchange gives an extended property back under the URI it was asked by.
fn sequence(it: Node<'_, '_>) -> Option<u32> {
    it.children()
        .filter(|p| p.is_element() && p.tag_name().name() == "ExtendedProperty")
        .find(|p| {
            child(*p, "ExtendedFieldURI")
                .and_then(|uri| uri.attribute("PropertyId"))
                .is_some_and(|id| id.trim().parse() == Ok(SEQUENCE_ID))
        })
        .and_then(|p| text(p, "Value")?.trim().parse().ok())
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
