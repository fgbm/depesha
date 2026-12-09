// A fake Exchange for the pictures and the e2e: EWS over plain http on 127.0.0.1, which the app
// allows for a local server only. The mailbox has the usual folders and no letters; its calendar
// holds `meetings`. Any Basic login is taken. An operation the fake does not know gets a SOAP fault
// with its name and a line on stderr, so the one to add is seen at once.
//
//   const ews = await startFakeEws({ meetings: [{ subject, start, end, response: "Accept" }] });
//   …the account's `ews.url` is ews.url…
//   ews.failCalendar();   the next calendar view gets an error of Exchange
//   await ews.stop();
//
// A meeting: `subject`, `start` and `end` (a Date, ms or an ISO instant), `allDay` (its ends are
// the mailbox's midnights), `location`, `organizer` ({ name, email }), `response` (EWS
// `MyResponseType`: Organizer, NoResponseReceived, Accept, Tentative, Decline), `cancelled`, `id`,
// `uid`. Node's `http` only: the e2e machines have nothing else.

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
const TOP = { well: "msgfolderroot", id: "F-top", name: "Верхний уровень хранилища информации" };
const STORE = { well: "root", id: "F-store", name: "" };

const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&apos;" })[c]);
const instant = (t) => new Date(t).toISOString().replace(/\.\d{3}Z$/, "Z");
const all = (body, re) => [...body.matchAll(re)].map((m) => m[1]);

const envelope = (inner) =>
  `<?xml version="1.0" encoding="utf-8"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body>${inner}</s:Body></s:Envelope>`;
const wrap = (op, messages) => envelope(`<m:${op}Response ${NS}><m:ResponseMessages>${messages}</m:ResponseMessages></m:${op}Response>`);
const ok = (op, inner = "") => `<m:${op}ResponseMessage ResponseClass="Success"><m:ResponseCode>NoError</m:ResponseCode>${inner}</m:${op}ResponseMessage>`;
const err = (op, code) =>
  `<m:${op}ResponseMessage ResponseClass="Error"><m:MessageText>${code}</m:MessageText><m:ResponseCode>${code}</m:ResponseCode></m:${op}ResponseMessage>`;
const fault = (op) =>
  envelope(`<s:Fault><faultcode>s:Client</faultcode><faultstring>the fake Exchange does not answer ${esc(op)}</faultstring></s:Fault>`);

function getFolder(body) {
  const known = [...FOLDERS, TOP, STORE];
  const asked = [...body.matchAll(/<t:(DistinguishedFolderId|FolderId) Id="([^"]+)"/g)];
  return asked
    .map(([, kind, id]) => {
      const f = known.find((x) => (kind === "FolderId" ? x.id : x.well) === id);
      if (!f) return err("GetFolder", "ErrorFolderNotFound");
      return ok("GetFolder", `<m:Folders><t:Folder><t:FolderId Id="${f.id}" ChangeKey="AQ"/><t:DisplayName>${esc(f.name)}</t:DisplayName></t:Folder></m:Folders>`);
    })
    .join("");
}

// Deep from the top of the mail or from the store's root: the same folders either way. The
// mailbox's size walk reads `PR_MESSAGE_SIZE_EXTENDED` (0x0E08) of each, the list ignores it.
function findFolder(body) {
  const offset = Number(body.match(/IndexedPageFolderView[^>]*Offset="(\d+)"/)?.[1] ?? 0);
  const page = FOLDERS.slice(offset)
    .map(
      (f) =>
        `<t:Folder><t:FolderId Id="${f.id}" ChangeKey="AQ"/><t:ParentFolderId Id="${TOP.id}"/><t:FolderClass>${f.cls}</t:FolderClass><t:DisplayName>${esc(f.name)}</t:DisplayName><t:ExtendedProperty><t:ExtendedFieldURI PropertyTag="0xe08" PropertyType="Long"/><t:Value>4096</t:Value></t:ExtendedProperty></t:Folder>`,
    )
    .join("");
  return ok("FindFolder", `<m:RootFolder IndexedPagingOffset="${FOLDERS.length}" TotalItemsInView="${FOLDERS.length}" IncludesLastItemInRange="true"><t:Folders>${page}</t:Folders></m:RootFolder>`);
}

function calendarItem(m) {
  const organizer = m.organizer
    ? `<t:Organizer><t:Mailbox><t:Name>${esc(m.organizer.name ?? "")}</t:Name><t:EmailAddress>${esc(m.organizer.email ?? "")}</t:EmailAddress><t:RoutingType>SMTP</t:RoutingType></t:Mailbox></t:Organizer>`
    : "";
  return (
    `<t:CalendarItem><t:ItemId Id="${esc(m.id)}" ChangeKey="DwAAAB"/><t:Subject>${esc(m.subject)}</t:Subject><t:UID>${esc(m.uid)}</t:UID>` +
    `<t:Start>${instant(m.start)}</t:Start><t:End>${instant(m.end)}</t:End><t:IsAllDayEvent>${!!m.allDay}</t:IsAllDayEvent>` +
    `<t:Location>${esc(m.location ?? "")}</t:Location><t:IsCancelled>${!!m.cancelled}</t:IsCancelled>` +
    `<t:MyResponseType>${m.response ?? "Accept"}</t:MyResponseType>${organizer}</t:CalendarItem>`
  );
}

// A `CalendarView` holds every meeting that overlaps its window; the mail folders have no items.
function findItem(body, meetings) {
  const view = body.match(/<m:CalendarView StartDate="([^"]+)" EndDate="([^"]+)"/);
  if (!view) return ok("FindItem", '<m:RootFolder IndexedPagingOffset="0" TotalItemsInView="0" IncludesLastItemInRange="true"><t:Items/></m:RootFolder>');
  const [from, to] = [Date.parse(view[1]), Date.parse(view[2])];
  const inside = meetings.filter((m) => new Date(m.start).getTime() < to && new Date(m.end).getTime() > from);
  return ok("FindItem", `<m:RootFolder TotalItemsInView="${inside.length}" IncludesLastItemInRange="true"><t:Items>${inside.map(calendarItem).join("")}</t:Items></m:RootFolder>`);
}

function answer(op, body, meetings) {
  switch (op) {
    case "GetFolder":
      return wrap(op, getFolder(body));
    case "FindFolder":
      return wrap(op, findFolder(body));
    case "FindItem":
      return wrap(op, findItem(body, meetings));
    case "SyncFolderItems":
      return wrap(op, ok(op, "<m:SyncState>fake-1</m:SyncState><m:IncludesLastItemInRange>true</m:IncludesLastItemInRange><m:Changes/>"));
    case "GetItem":
      return wrap(op, all(body, /<t:ItemId Id="([^"]+)"/g).map(() => err(op, "ErrorItemNotFound")).join(""));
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
export async function startFakeEws({ meetings = [] } = {}) {
  const list = meetings.map((m, i) => ({ id: `AAMkMeeting${i + 1}`, uid: `040000008200E00074C5B7101A82E0080000000000000000000000000000000${i + 1}`, ...m }));
  const ops = [];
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
      const reply = refused ? wrap(op, err(op, "ErrorServerBusy")) : answer(op, body, list);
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
