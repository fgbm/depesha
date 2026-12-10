//! The meetings of an Exchange mailbox, through EWS.

use chrono::{DateTime, Datelike, Timelike, Utc};
use depesha_core::calendar::{Party, Wall};
use depesha_core::ews::{Session, child, parse, single, text};
use depesha_core::{Error, Result, mailbox_tag};
use roxmltree::Node;

use crate::{Event, Mine};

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

/// The meetings of the mailbox's calendar between `from` and `to`. Exchange expands a repeated
/// meeting in a `CalendarView` itself: each occurrence comes as an item of its own.
pub async fn events(s: &mut Session, account_id: &str, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Vec<Event>> {
    let text_ = s.call(&find_body(from, to)).await?;
    let doc = parse(&text_)?;
    let resp = single(&doc)?;
    let root = child(resp, "RootFolder").ok_or_else(|| Error::Protocol("FindItem without RootFolder".into()))?;
    // A view cut short would hide meetings without a word.
    if root
        .attribute("IncludesLastItemInRange")
        .is_some_and(|last| matches!(last.trim(), "false" | "0"))
    {
        return Err(Error::Protocol("the calendar view is cut short".into()));
    }
    let items = child(root, "Items").ok_or_else(|| Error::Protocol("FindItem without Items".into()))?;
    let mut skipped = 0_usize;
    let events = items
        .children()
        .filter(Node::is_element)
        .filter_map(|it| {
            let e = event(it, account_id);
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

fn find_body(from: DateTime<Utc>, to: DateTime<Utc>) -> String {
    let fields: String = FIELDS
        .iter()
        .map(|uri| format!(r#"<t:FieldURI FieldURI="{uri}"/>"#))
        .collect();
    let time = "%Y-%m-%dT%H:%M:%SZ";
    format!(
        r#"<m:FindItem Traversal="Shallow"><m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:AdditionalProperties>{fields}</t:AdditionalProperties></m:ItemShape><m:CalendarView StartDate="{}" EndDate="{}"/><m:ParentFolderIds><t:DistinguishedFolderId Id="calendar"/></m:ParentFolderIds></m:FindItem>"#,
        from.format(time),
        to.format(time),
    )
}

// An item without an id or its times is left out.
fn event(it: Node<'_, '_>, account_id: &str) -> Option<Event> {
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
        calendar: None,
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
