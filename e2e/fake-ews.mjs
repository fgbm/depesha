// A fake Exchange for the pictures and the e2e: EWS over plain http on 127.0.0.1, which the app
// allows for a local server only. The mailbox has the usual folders and no letters; its calendar
// holds `meetings`, `calendars` are more calendar folders under it, and `deleted` are calendar
// folders in Deleted Items. Any Basic login is taken. An operation the fake does not know gets a
// SOAP fault with its name and a line on stderr, so the one to add is seen at once.
//
//   const ews = await startFakeEws({
//     meetings: [{ subject, start, end, response: "Accept" }],
//     calendars: [{ name: "Проекты", meetings: [...] }],   folders F-cal-1, F-cal-2, …
//     deleted: [{ name: "Старый", meetings: [...] }],      folders F-del-1, F-del-2, …
//   });
//   …the account's `ews.url` is ews.url…
//   ews.failCalendar();   the next calendar view gets an error of Exchange, whatever the folder
//   ews.removed           the ids `DeleteItem` took off the calendar, in order
//   await ews.stop();
//
// A meeting: `subject`, `start` and `end` (a Date, ms or an ISO instant), `allDay` (its ends are
// the mailbox's midnights), `location`, `organizer` ({ name, email }), `response` (EWS
// `MyResponseType`: Organizer, NoResponseReceived, Accept, Tentative, Decline), `cancelled`, `id`,
// `uid`, `body` (its text, which `GetItem` gives), `type` (EWS `CalendarItemType`: Single, the
// default, Occurrence or Exception). `DeleteItem` takes a meeting off its folder, and by
// `RecurringMasterItemId` every meeting of its folder with the occurrence's `uid`: its series.
// The mailbox has no letters, so the app removes only a meeting that is `cancelled`.
// A meeting at «Teams» or «Zoom» without a `body` has the one Outlook writes, with a link into the
// call. Node's `http` only: the e2e machines have nothing else.

import { createServer } from "node:http";

const NS = 'xmlns:m="http://schemas.microsoft.com/exchange/services/2006/messages" xmlns:t="http://schemas.microsoft.com/exchange/services/2006/types"';

// The ids are the fake's own; the names are those of a Russian Exchange.
const FOLDERS = [
  { well: "inbox", id: "F-inbox", name: "Входящие", cls: "IPF.Note" },
  { well: "sentitems", id: "F-sent", name: "Отправленные", cls: "IPF.Note" },
  { well: "drafts", id: "F-drafts", name: "Черновики", cls: "IPF.Note" },
  { well: "deleteditems", id: "F-deleted", name: "Удаленные", cls: "IPF.Note" },
  { well: "junkemail", id: "F-junk", name: "Нежелательная почта", cls: "IPF.Note" },
  { well: "outbox", id: "F-outbox", name: "Исходящие", cls: "IPF.Note" },
  { well: "calendar", id: "F-calendar", name: "Календарь", cls: "IPF.Appointment" },
  { well: "contacts", id: "F-contacts", name: "Контакты", cls: "IPF.Contact" },
];
const TOP = { well: "msgfolderroot", id: "F-top", name: "Верхний уровень хранилища информации", parent: "F-store" };
const STORE = { well: "root", id: "F-store", name: "" };
const CALENDAR = "IPF.Appointment";

const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&apos;" })[c]);
const instant = (t) => new Date(t).toISOString().replace(/\.\d{3}Z$/, "Z");
const all = (body, re) => [...body.matchAll(re)].map((m) => m[1]);
// Exchange gives a calendar folder as `CalendarFolder`.
const element = (f) => (f.cls === CALENDAR ? "t:CalendarFolder" : "t:Folder");
const byRef = (known, kind, id) => known.find((x) => (kind === "FolderId" ? x.id : x.well) === id);
const parentOf = (body) => body.match(/<m:ParentFolderIds>\s*<t:(DistinguishedFolderId|FolderId) Id="([^"]+)"/);

const envelope = (inner) =>
  `<?xml version="1.0" encoding="utf-8"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body>${inner}</s:Body></s:Envelope>`;
const wrap = (op, messages) => envelope(`<m:${op}Response ${NS}><m:ResponseMessages>${messages}</m:ResponseMessages></m:${op}Response>`);
const ok = (op, inner = "") => `<m:${op}ResponseMessage ResponseClass="Success"><m:ResponseCode>NoError</m:ResponseCode>${inner}</m:${op}ResponseMessage>`;
const err = (op, code) =>
  `<m:${op}ResponseMessage ResponseClass="Error"><m:MessageText>${code}</m:MessageText><m:ResponseCode>${code}</m:ResponseCode></m:${op}ResponseMessage>`;
const fault = (op) =>
  envelope(`<s:Fault><faultcode>s:Client</faultcode><faultstring>the fake Exchange does not answer ${esc(op)}</faultstring></s:Fault>`);

// The usual folders hang under the top of the mail, the `calendars` under the calendar and the
// `deleted` in Deleted Items. A calendar folder holds its meetings; their ids run on across them.
function mailbox(meetings, calendars, deleted) {
  let n = 0;
  const numbered = (list = []) =>
    list.map((m) => {
      n += 1;
      return { id: `AAMkMeeting${n}`, uid: `040000008200E00074C5B7101A82E0080000000000000000000000000000000${n}`, ...m };
    });
  const usual = FOLDERS.map((f) => ({ ...f, parent: TOP.id, meetings: f.cls === CALENDAR ? numbered(meetings) : undefined }));
  const more = (list, prefix, parent) => list.map((c, i) => ({ id: `${prefix}-${i + 1}`, name: c.name, cls: CALENDAR, parent, meetings: numbered(c.meetings) }));
  return [...usual, ...more(calendars, "F-cal", "F-calendar"), ...more(deleted, "F-del", "F-deleted")];
}

function getFolder(body, folders) {
  const known = [...folders, TOP, STORE];
  const asked = [...body.matchAll(/<t:(DistinguishedFolderId|FolderId) Id="([^"]+)"/g)];
  return asked
    .map(([, kind, id]) => {
      const f = byRef(known, kind, id);
      if (!f) return err("GetFolder", "ErrorFolderNotFound");
      return ok("GetFolder", `<m:Folders><${element(f)}><t:FolderId Id="${f.id}" ChangeKey="AQ"/><t:DisplayName>${esc(f.name)}</t:DisplayName></${element(f)}></m:Folders>`);
    })
    .join("");
}

// Deep from the top of the mail or from the store's root: the same folders either way, each with
// its parent and class, a page of `MaxEntriesReturned` from `Offset`. The mailbox's size walk reads
// `PR_MESSAGE_SIZE_EXTENDED` (0x0E08) of each, the folder lists ignore it.
function findFolder(body, folders) {
  const offset = Number(body.match(/IndexedPageFolderView[^>]*Offset="(\d+)"/)?.[1] ?? 0);
  const max = Number(body.match(/IndexedPageFolderView[^>]*MaxEntriesReturned="(\d+)"/)?.[1] ?? folders.length);
  const end = Math.min(offset + max, folders.length);
  const page = folders
    .slice(offset, end)
    .map(
      (f) =>
        `<${element(f)}><t:FolderId Id="${f.id}" ChangeKey="AQ"/><t:ParentFolderId Id="${f.parent}"/><t:FolderClass>${f.cls}</t:FolderClass><t:DisplayName>${esc(f.name)}</t:DisplayName><t:ExtendedProperty><t:ExtendedFieldURI PropertyTag="0xe08" PropertyType="Long"/><t:Value>4096</t:Value></t:ExtendedProperty></${element(f)}>`,
    )
    .join("");
  return ok("FindFolder", `<m:RootFolder IndexedPagingOffset="${end}" TotalItemsInView="${folders.length}" IncludesLastItemInRange="${end >= folders.length}"><t:Folders>${page}</t:Folders></m:RootFolder>`);
}

// `more` goes inside the item: what a `GetItem` asks beyond the view's properties.
function calendarItem(m, more = "") {
  const organizer = m.organizer
    ? `<t:Organizer><t:Mailbox><t:Name>${esc(m.organizer.name ?? "")}</t:Name><t:EmailAddress>${esc(m.organizer.email ?? "")}</t:EmailAddress><t:RoutingType>SMTP</t:RoutingType></t:Mailbox></t:Organizer>`
    : "";
  return (
    `<t:CalendarItem><t:ItemId Id="${esc(m.id)}" ChangeKey="DwAAAB"/>${more}<t:Subject>${esc(m.subject)}</t:Subject><t:UID>${esc(m.uid)}</t:UID>` +
    `<t:Start>${instant(m.start)}</t:Start><t:End>${instant(m.end)}</t:End><t:IsAllDayEvent>${!!m.allDay}</t:IsAllDayEvent>` +
    `<t:Location>${esc(m.location ?? "")}</t:Location><t:IsCancelled>${!!m.cancelled}</t:IsCancelled>` +
    `<t:AppointmentState>${m.cancelled ? 7 : 3}</t:AppointmentState>` +
    `<t:MyResponseType>${m.response ?? "Accept"}</t:MyResponseType>${organizer}</t:CalendarItem>`
  );
}

const BODIES = {
  Teams:
    "Повестка встречи.\r\n________________\r\nСобрание Microsoft Teams\r\nПрисоединиться: <https://teams.microsoft.com/l/meetup-join/19%3ameeting_fake%40thread.v2/0>\r\nИдентификатор собрания: 000 000 000 000\r\n",
  Zoom: "Повестка встречи.\r\nПодключиться к конференции Zoom: https://us02web.zoom.us/j/0000000000\r\n",
};

// The app reads the bodies of the meetings a `CalendarView` gave, as text, and reads one it
// removes as the view gives it, with its kind and its folder; the mailbox has no letters, so any
// other item is not found.
function getItem(body, folders) {
  const meetings = folders.flatMap((f) => (f.meetings ?? []).map((m) => ({ m, folder: f })));
  const removal = body.includes('FieldURI="calendar:CalendarItemType"');
  return all(body, /<t:ItemId Id="([^"]+)"/g)
    .map((id) => {
      const found = meetings.find((x) => esc(x.m.id) === id);
      if (!found) return err("GetItem", "ErrorItemNotFound");
      const { m, folder } = found;
      const item = removal
        ? calendarItem(m, `<t:ParentFolderId Id="${esc(folder.id)}" ChangeKey="AQ"/><t:CalendarItemType>${m.type ?? "Single"}</t:CalendarItemType>`)
        : `<t:CalendarItem><t:ItemId Id="${esc(m.id)}" ChangeKey="DwAAAB"/><t:Body BodyType="Text">${esc(m.body ?? BODIES[m.location] ?? "")}</t:Body></t:CalendarItem>`;
      return ok("GetItem", `<m:Items>${item}</m:Items>`);
    })
    .join("");
}

// Takes each meeting named off its folder: by `ItemId` the meeting, by `RecurringMasterItemId`
// its series. One gone already is not found, as on Exchange.
function deleteItem(body, folders, removed) {
  return [...body.matchAll(/<t:(ItemId Id|RecurringMasterItemId OccurrenceId)="([^"]+)"/g)]
    .map(([, how, id]) => {
      const folder = folders.find((f) => (f.meetings ?? []).some((x) => esc(x.id) === id));
      if (!folder) return err("DeleteItem", "ErrorItemNotFound");
      const m = folder.meetings.find((x) => esc(x.id) === id);
      const gone = how.startsWith("Recurring") ? folder.meetings.filter((x) => x.uid === m.uid) : [m];
      folder.meetings = folder.meetings.filter((x) => !gone.includes(x));
      removed.push(...gone.map((x) => x.id));
      return ok("DeleteItem");
    })
    .join("");
}

// A `CalendarView` holds every meeting of the folder asked that overlaps its window; the mail
// folders have no items.
function findItem(body, folders) {
  const view = body.match(/<m:CalendarView StartDate="([^"]+)" EndDate="([^"]+)"/);
  if (!view) return ok("FindItem", '<m:RootFolder IndexedPagingOffset="0" TotalItemsInView="0" IncludesLastItemInRange="true"><t:Items/></m:RootFolder>');
  const parent = parentOf(body);
  const folder = parent && byRef(folders, parent[1], parent[2]);
  if (!folder) return err("FindItem", "ErrorFolderNotFound");
  const [from, to] = [Date.parse(view[1]), Date.parse(view[2])];
  const inside = (folder.meetings ?? []).filter((m) => new Date(m.start).getTime() < to && new Date(m.end).getTime() > from);
  return ok("FindItem", `<m:RootFolder TotalItemsInView="${inside.length}" IncludesLastItemInRange="true"><t:Items>${inside.map(calendarItem).join("")}</t:Items></m:RootFolder>`);
}

function answer(op, body, folders, removed) {
  switch (op) {
    case "GetFolder":
      return wrap(op, getFolder(body, folders));
    case "FindFolder":
      return wrap(op, findFolder(body, folders));
    case "FindItem":
      return wrap(op, findItem(body, folders));
    case "SyncFolderItems":
      return wrap(op, ok(op, "<m:SyncState>fake-1</m:SyncState><m:IncludesLastItemInRange>true</m:IncludesLastItemInRange><m:Changes/>"));
    case "GetItem":
      return wrap(op, getItem(body, folders));
    case "DeleteItem":
      return wrap(op, deleteItem(body, folders, removed));
    case "ResolveNames":
      return wrap(op, err(op, "ErrorNameResolutionNoResults"));
    // No streaming notifications: the app checks the inbox on a timer instead.
    case "Subscribe":
      return wrap(op, err(op, "ErrorInvalidSubscriptionRequest"));
    case "Unsubscribe":
      return wrap(op, ok(op));
    case "GetUserPhoto":
      return envelope(`<m:GetUserPhotoResponse ResponseClass="Error" ${NS}><m:MessageText>No photo</m:MessageText><m:ResponseCode>ErrorItemNotFound</m:ResponseCode><m:HasChanged>false</m:HasChanged><m:PictureData/></m:GetUserPhotoResponse>`);
    default:
      return null;
  }
}

/** Starts the fake on a free port of 127.0.0.1. `ops` lists the operations asked, in order. */
export async function startFakeEws({ meetings = [], calendars = [], deleted = [] } = {}) {
  const folders = mailbox(meetings, calendars, deleted);
  const ops = [];
  const removed = [];
  let refusals = 0;
  const server = createServer((req, res) => {
    const chunks = [];
    req.on("data", (c) => chunks.push(c));
    req.on("end", () => {
      const send = (status, text, headers = {}) => {
        const data = Buffer.from(text, "utf-8");
        res.writeHead(status, { "Content-Type": "text/xml; charset=utf-8", "Content-Length": data.length, ...headers });
        res.end(data);
      };
      if (!req.headers.authorization) return send(401, "", { "WWW-Authenticate": 'Basic realm="fake-ews"' });
      const body = Buffer.concat(chunks).toString("utf-8");
      const op = body.match(/<(?:\w+:)?Body[^>]*>\s*<(?:\w+:)?(\w+)/)?.[1] ?? "?";
      ops.push(op);
      const refused = op === "FindItem" && refusals > 0 && body.includes("<m:CalendarView ");
      if (refused) refusals--;
      const reply = refused ? wrap(op, err(op, "ErrorServerBusy")) : answer(op, body, folders, removed);
      if (reply) return send(200, reply);
      console.error(`fake EWS: no answer for ${op}`);
      send(500, fault(op));
    });
  });
  // The app keeps its connection between requests; a server that drops an idle one under it
  // would show as a lost link.
  server.keepAliveTimeout = 0;
  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", resolve);
  });
  const { port } = server.address();
  return {
    url: `http://127.0.0.1:${port}/EWS/Exchange.asmx`,
    ops,
    removed,
    /** The next `times` calendar views get `ErrorServerBusy`; the mail folders are answered as before. */
    failCalendar: (times = 1) => {
      refusals = times;
    },
    /** Closes the port and every open connection: the mailbox stops answering. */
    stop: () =>
      new Promise((resolve) => {
        server.close(() => resolve());
        server.closeAllConnections();
      }),
  };
}
