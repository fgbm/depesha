//! The calendar folders of an Exchange mailbox and their meetings, through EWS.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Datelike, TimeDelta, TimeZone, Timelike, Utc};
use depesha_core::calendar::{Party, Wall, description, item_title, meeting_link};
use depesha_core::ews::{
    RawFolder, Session, change_key_of, child, distinguished, escape, folder_tree, item_ref, parse, responses, single,
    text,
};
use depesha_core::{Error, Result, Say, mailbox_tag};
use roxmltree::Node;

use crate::caldav::Calendar;
use crate::{CancelledBy, Event, Mine, cancelled_by};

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

// Items per `GetItem` of bodies: a body may be long, and fewer items keep one answer small.
const BODIES_PER_ASK: usize = 100;

// The named property (`PS_PUBLIC_STRINGS`) Teams writes its meeting's link into. Safe Links
// rewrites the links of the body, not this one.
const TEAMS_URL: &str = "SkypeTeamsMeetingUrl";

// Bodies kept for a mailbox, its calendars together: a busy week is a few hundred meetings.
const KEPT: usize = 2_000;

// Days a body is kept after its meeting ends: longer than the week the grid shows, so a read of
// another window does not forget the week's past days.
const KEPT_DAYS: i64 = 8;

// The cancelled bit of `AppointmentState`, a bit set (MS-OXOCAL `asfCanceled`). Exchange may set
// it on a meeting whose `IsCancelled` stays false.
const CANCELLED: u32 = 4;

// The answer about an item that is not there.
const GONE: &str = "ErrorItemNotFound";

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

/// What the bodies of a mailbox's meetings gave, by calendar folder, kept between reads so that a
/// read asks `GetItem` only for the meetings new or changed since. The grid, the reminders and
/// other readers read windows of their own, so a read forgets only the meetings of its window it
/// did not give, besides those long over and, past a bound, those that end first.
#[derive(Debug, Default)]
pub struct Bodies(HashMap<String, HashMap<String, Body>>);

// What one version of a meeting's body gave, and when the meeting was.
#[derive(Debug, Clone)]
struct Body {
    change_key: String,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    link: Option<String>,
    description: Option<String>,
}

impl Bodies {
    // After a read of `calendar` between `from` and `to` gave `events`, forgets in that calendar
    // the meetings of the window the read did not give: deleted or moved. In every calendar it
    // forgets the meetings that ended `KEPT_DAYS` before `now`, unless this read gave them. Past
    // `KEPT`, the meetings that end first go first.
    fn forget(
        &mut self,
        calendar: &str,
        events: &[Event],
        (from, to): (DateTime<Utc>, DateTime<Utc>),
        now: DateTime<Utc>,
    ) {
        let given: HashSet<&str> = events.iter().map(|e| e.id.as_str()).collect();
        let old = now
            .checked_sub_signed(TimeDelta::days(KEPT_DAYS))
            .unwrap_or(DateTime::<Utc>::MIN_UTC);
        for (folder, known) in &mut self.0 {
            let read = folder == calendar;
            known.retain(|id, body| {
                if read && given.contains(id.as_str()) {
                    return true;
                }
                // A meeting of no length is in the window when it starts there.
                let in_window = body.start < to && (body.end > from || body.start >= from);
                !(read && in_window) && body.end >= old
            });
        }
        self.0.retain(|_, known| !known.is_empty());
        let count: usize = self.0.values().map(HashMap::len).sum();
        if count <= KEPT {
            return;
        }
        let mut ends: Vec<(DateTime<Utc>, String, String)> = self
            .0
            .iter()
            .flat_map(|(folder, known)| known.iter().map(|(id, body)| (body.end, folder.clone(), id.clone())))
            .collect();
        ends.sort_unstable();
        for (_, folder, id) in ends.into_iter().take(count - KEPT) {
            if let Some(known) = self.0.get_mut(&folder) {
                known.remove(&id);
            }
        }
    }

    fn drop_meeting(&mut self, id: &str) {
        for known in self.0.values_mut() {
            known.remove(id);
        }
        self.0.retain(|_, known| !known.is_empty());
    }
}

/// The meetings of the calendar folder `calendar` (its EWS id) between `from` and `to`, with the
/// link and the description their bodies give. Exchange expands a repeated meeting in a
/// `CalendarView` itself: each occurrence comes as an item of its own. `now` tells `bodies`
/// which meetings are over.
pub async fn events(
    s: &mut Session,
    bodies: &mut Bodies,
    account_id: &str,
    calendar: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<Vec<Event>> {
    let text_ = s.call(&find_body(calendar, from, to)).await?;
    let mut events = found(&text_, account_id, calendar)?;
    // A failed read keeps what it learned: a body is kept by the meeting's version, so it is
    // never wrong, and the next read forgets what it must.
    let known = bodies.0.entry(calendar.to_owned()).or_default();
    read_bodies(s, account_id, known, &mut events).await?;
    bodies.forget(calendar, &events, (from, to), now);
    Ok(events)
}

/// A meeting read for a removal by [`remove`].
#[derive(Debug)]
pub struct Found {
    /// As [`events`] gives it, its calendar being the folder that holds it.
    pub event: Event,
    // The id the meeting was asked by.
    id: String,
    kind: Kind,
    // What `DeleteItem` names for the meeting's series.
    series: String,
}

// `CalendarItemType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Single,
    Occurrence,
    Exception,
}

/// Reads the meeting `id`, an [`Event::id`] of one of `calendars`, for its removal; none when it
/// is gone. The id comes from the plugin: an item that is no meeting, a series named by its own
/// id, or a meeting in no calendar folder of the mailbox is refused.
pub async fn find(s: &mut Session, account_id: &str, calendars: &[Calendar], id: &str) -> Result<Option<Found>> {
    let text_ = s.call(&get_meeting(id)).await?;
    let doc = parse(&text_)?;
    let message = match single(&doc) {
        Ok(message) => message,
        Err(Error::Ews { code, .. }) if code == GONE => return Ok(None),
        Err(e) => return Err(e),
    };
    let item = child(message, "Items")
        .and_then(|items| items.first_element_child())
        .filter(|item| item.tag_name().name() == "CalendarItem")
        .ok_or_else(|| Error::Protocol("EWS: the item to remove is not a meeting".into()))?;
    let folder = child(item, "ParentFolderId")
        .and_then(|folder| folder.attribute("Id"))
        .filter(|folder| calendars.iter().any(|c| c.href == *folder))
        .ok_or_else(|| Error::Protocol("EWS: the meeting is in no calendar of the mailbox".into()))?;
    let kind = match text(item, "CalendarItemType").map(str::trim) {
        Some("Single") => Kind::Single,
        Some("Occurrence") => Kind::Occurrence,
        Some("Exception") => Kind::Exception,
        // A `CalendarView` gives each occurrence on its own, never the series.
        Some("RecurringMaster") => {
            return Err(Error::Protocol("EWS: a series is removed by its occurrence".into()));
        }
        _ => return Err(Error::Protocol("EWS: the meeting's kind is unknown".into())),
    };
    let event = event(item, account_id, folder)
        .ok_or_else(|| Error::Protocol("EWS: the meeting has no readable times".into()))?;
    let key = change_key_of(item)
        .map(|key| format!(r#" ChangeKey="{}""#, escape(&key)))
        .unwrap_or_default();
    let series = format!(r#"<t:RecurringMasterItemId OccurrenceId="{}"{key}/>"#, escape(id));
    Ok(Some(Found {
        event,
        id: id.to_owned(),
        kind,
        series,
    }))
}

/// Takes the meeting `found` off its calendar when [`cancelled_by`] holds it cancelled, and tells
/// nobody; `letter` is as there. A single meeting or a series goes into Deleted Items; Exchange
/// notes a deleted occurrence on its series. An occurrence its server flags carries the series'
/// flag, as Exchange makes an occurrence cancelled alone an exception, so the series goes. A
/// letter cancels a whole series, so an exception goes with it. A meeting held live is
/// [`Say::CalendarChanged`]; one gone already is no error.
pub async fn remove(s: &mut Session, bodies: &mut Bodies, found: Found, letter: Option<u32>) -> Result<()> {
    let series = match (cancelled_by(&found.event, letter), found.kind) {
        (None, _) => return Err(Error::Said(Say::CalendarChanged)),
        (Some(_), Kind::Single) | (Some(CancelledBy::Server), Kind::Exception) => false,
        (Some(_), Kind::Occurrence | Kind::Exception) => true,
    };
    let target = if series {
        found.series
    } else {
        item_ref(&found.id, None)
    };
    let text_ = match s.call(&delete_body(&target)).await {
        Ok(text_) => text_,
        // `Session::call` does not tell whether the request went out, and the connection the read
        // just used carries it: a broken link or a timeout is taken for one after the request
        // went out. Run again, the removal could find the meeting in Deleted Items, out of the
        // calendars, and refuse it.
        Err(e @ (Error::Io(_) | Error::Closed | Error::Timeout(_))) => {
            tracing::debug!(
                kind = e.kind().as_str(),
                tag = e.tag(),
                "calendar: a DeleteItem got no answer"
            );
            return Err(Error::Said(Say::CalendarUnconfirmed));
        }
        Err(e) => return Err(e),
    };
    match single(&parse(&text_)?) {
        Ok(_) => {}
        Err(Error::Ews { code, .. }) if code == GONE => {}
        Err(e) => return Err(e),
    }
    bodies.drop_meeting(&found.id);
    Ok(())
}

// The meeting as `find_body` asks it, with its kind and its folder.
fn get_meeting(id: &str) -> String {
    let fields: String = FIELDS
        .iter()
        .chain(&["calendar:CalendarItemType", "item:ParentFolderId"])
        .map(|uri| format!(r#"<t:FieldURI FieldURI="{uri}"/>"#))
        .collect();
    format!(
        r#"<m:GetItem><m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:AdditionalProperties>{fields}{}</t:AdditionalProperties></m:ItemShape><m:ItemIds>{}</m:ItemIds></m:GetItem>"#,
        sequence_uri(),
        item_ref(id, None)
    )
}

// `MoveToDeletedItems` leaves a meeting or a series where the user can find it. The meeting is
// off already, so nobody is sent a cancellation.
fn delete_body(target: &str) -> String {
    format!(
        r#"<m:DeleteItem DeleteType="MoveToDeletedItems" SendMeetingCancellations="SendToNone" AffectedTaskOccurrences="AllOccurrences"><m:ItemIds>{target}</m:ItemIds></m:DeleteItem>"#
    )
}

// Fills in the link and the description of each meeting: from `known` when it holds the meeting's
// version, else from its body, which `known` then keeps.
async fn read_bodies(
    s: &mut Session,
    account_id: &str,
    known: &mut HashMap<String, Body>,
    events: &mut [Event],
) -> Result<()> {
    let mut unread = Vec::new();
    for (n, event) in events.iter_mut().enumerate() {
        let same = event
            .change_key
            .as_deref()
            .and_then(|key| known.get(&event.id).filter(|body| body.change_key == key));
        match same {
            Some(body) => {
                event.link.clone_from(&body.link);
                event.description.clone_from(&body.description);
            }
            None => unread.push(n),
        }
    }
    let mut refused = Vec::new();
    for chunk in unread.chunks(BODIES_PER_ASK) {
        let ids: Vec<&str> = chunk
            .iter()
            .filter_map(|&n| events.get(n))
            .map(|e| e.id.as_str())
            .collect();
        let text_ = s.call(&get_body(&ids)).await?;
        let answers = answers(&text_, ids.len())?;
        for (&n, answer) in chunk.iter().zip(answers) {
            let Some(event) = events.get_mut(n) else {
                continue;
            };
            let kept = match answer {
                Got::Item { body, teams } => {
                    let texts = [event.location.as_deref(), Some(body.as_str())];
                    event.link = meeting_link(teams.as_deref(), texts.into_iter().flatten());
                    event.description = description(&body);
                    true
                }
                // The meeting is as the view gave it; only its notes are missing. A refusal that
                // lasts is kept for this version, as a body is, so that a delegate refused every
                // body does not ask them at every read.
                Got::Refused { code, lasting } => {
                    refused.push(code);
                    event.link = meeting_link([], event.location.as_deref());
                    event.description = None;
                    lasting
                }
            };
            // A meeting without a version is asked again next time.
            if kept
                && let Some(change_key) = &event.change_key
                && let (Some(start), Some(end)) = (instant(&event.start), instant(&event.end))
            {
                let body = Body {
                    change_key: change_key.clone(),
                    start,
                    end,
                    link: event.link.clone(),
                    description: event.description.clone(),
                };
                known.insert(event.id.clone(), body);
            }
        }
    }
    if !refused.is_empty() {
        let count = refused.len();
        refused.sort_unstable();
        refused.dedup();
        tracing::debug!(
            account = %mailbox_tag(account_id),
            codes = ?refused,
            "calendar: {count} meeting bodies left unread"
        );
    }
    Ok(())
}

// In UTC and to the minute, as `wall` keeps a time.
fn instant(w: &Wall) -> Option<DateTime<Utc>> {
    Utc.with_ymd_and_hms(w.year, w.month, w.day, w.hour, w.minute, 0)
        .single()
}

// The meetings of a `FindItem` answer, their bodies not read yet.
fn found(text_: &str, account_id: &str, calendar: &str) -> Result<Vec<Event>> {
    let doc = parse(text_)?;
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
        r#"<m:FindItem Traversal="Shallow"><m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:AdditionalProperties>{fields}{}</t:AdditionalProperties></m:ItemShape><m:CalendarView StartDate="{}" EndDate="{}"/><m:ParentFolderIds><t:FolderId Id="{}"/></m:ParentFolderIds></m:FindItem>"#,
        sequence_uri(),
        from.format(time),
        to.format(time),
        escape(calendar),
    )
}

fn sequence_uri() -> String {
    format!(
        r#"<t:ExtendedFieldURI DistinguishedPropertySetId="Appointment" PropertyId="{SEQUENCE_ID}" PropertyType="Integer"/>"#
    )
}

// `JoinOnlineMeetingUrl` is not asked: what Exchange gives for it depends on its version.
fn get_body(ids: &[&str]) -> String {
    let ids: String = ids
        .iter()
        .map(|id| format!(r#"<t:ItemId Id="{}"/>"#, escape(id)))
        .collect();
    format!(
        r#"<m:GetItem><m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:BodyType>Text</t:BodyType><t:AdditionalProperties><t:FieldURI FieldURI="item:Body"/><t:ExtendedFieldURI DistinguishedPropertySetId="PublicStrings" PropertyName="{TEAMS_URL}" PropertyType="String"/></t:AdditionalProperties></m:ItemShape><m:ItemIds>{ids}</m:ItemIds></m:GetItem>"#
    )
}

// What `GetItem` gave for one meeting.
enum Got {
    Item { body: String, teams: Option<String> },
    // The code of a refusal of this item alone: deleted since the view, broken, and the like.
    // `lasting` when the same version of the item would get it again.
    Refused { code: String, lasting: bool },
}

// The answer for each of the `asked` items of a `GetItem`, in the order asked: EWS gives one
// message for each item. An answer for another number of items fails the read, as a refused
// view does.
fn answers(text_: &str, asked: usize) -> Result<Vec<Got>> {
    let doc = parse(text_)?;
    let answers = responses(&doc);
    if answers.len() != asked {
        return Err(Error::Protocol(format!(
            "GetItem answered {} of {asked} meetings",
            answers.len()
        )));
    }
    Ok(answers
        .into_iter()
        .map(|answer| match answer {
            Ok(message) => {
                let item = child(message, "Items").and_then(|items| items.first_element_child());
                Got::Item {
                    body: item.and_then(|item| text(item, "Body")).unwrap_or_default().to_owned(),
                    teams: item.and_then(teams_link),
                }
            }
            // A meeting deleted since the view leaves with the next view, so its refusal is not
            // kept.
            Err(e) => Got::Refused {
                lasting: !e.is_transient() && !matches!(&e, Error::Ews { code, .. } if code == GONE),
                code: match e {
                    Error::Ews { code, .. } => code,
                    e => e.tag().to_owned(),
                },
            },
        })
        .collect())
}

fn teams_link(item: Node<'_, '_>) -> Option<String> {
    extended(item)
        .find(|(uri, _)| uri.attribute("PropertyName") == Some(TEAMS_URL))
        .and_then(|(_, value)| value)
        .map(str::to_owned)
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
        title: item_title(text(it, "Subject").unwrap_or_default()),
        start,
        end,
        all_day,
        location: filled(it, "Location"),
        link: None,
        description: None,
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

fn sequence(it: Node<'_, '_>) -> Option<u32> {
    extended(it)
        .find(|(uri, _)| {
            uri.attribute("PropertyId")
                .is_some_and(|id| id.trim().parse() == Ok(SEQUENCE_ID))
        })
        .and_then(|(_, value)| value?.trim().parse().ok())
}

// The extended properties of an item, each as its URI and its value. Exchange gives a property
// back under the URI it was asked by.
fn extended<'a, 'i>(it: Node<'a, 'i>) -> impl Iterator<Item = (Node<'a, 'i>, Option<&'a str>)> {
    it.children()
        .filter(|p| p.is_element() && p.tag_name().name() == "ExtendedProperty")
        .filter_map(|p| Some((child(p, "ExtendedFieldURI")?, text(p, "Value"))))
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
