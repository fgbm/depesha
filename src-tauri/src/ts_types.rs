//! The TypeScript types of the interface, written from the Rust structs they travel as (#143).
//! `src/lib/generated/types.ts` is the interface's one place for its types, and a plugin API can
//! later be built on the same source (#155). A plugin may not import from there, so the types only
//! its backend answers with go to a file in its own folder. Run `scripts/gen-types.sh` after a type
//! changes; the test below fails when a file is stale.

use ts_rs::{Config, TS};

/// The types of the list by their TypeScript name, with their declarations, and the names they use.
#[derive(Default)]
struct Decls {
    declared: std::collections::BTreeMap<String, String>,
    used: std::collections::BTreeSet<String>,
}

/// A generated file: where it lives from the root, its types, and the names it takes from the
/// plugin contract instead of declaring them.
struct File {
    path: &'static str,
    imports: &'static [&'static str],
    types: fn(&Config) -> Decls,
}

const FILES: &[File] = &[
    File {
        path: "src/lib/generated/types.ts",
        imports: &[],
        types: core,
    },
    File {
        path: "plugins/calendar/generated.ts",
        imports: &["Answer", "Party", "Wall"],
        types: calendar,
    },
    File {
        path: "plugins/mcp/generated.ts",
        imports: &["Addr"],
        types: mcp,
    },
];

fn decl<T: TS + 'static + ?Sized>(cfg: &Config, out: &mut Decls) {
    let name = T::name(cfg);
    let was = out.declared.insert(name.clone(), format!("export {}", T::decl(cfg)));
    assert!(was.is_none(), "два типа с именем {name}: переименуй один (ts(rename))");
    out.used.extend(T::dependencies(cfg).into_iter().map(|d| d.ts_name));
}

/// Every type the interface gets, by name. A type used inside one of these must be here too.
#[allow(
    clippy::too_many_lines,
    reason = "a list of declarations, one line each: the list is the function"
)]
fn core(cfg: &Config) -> Decls {
    let mut out = Decls::default();
    decl::<crate::tasks::TaskKind>(cfg, &mut out);
    decl::<crate::tasks::TaskState>(cfg, &mut out);
    decl::<crate::updater::UpdateState>(cfg, &mut out);
    decl::<crate::state::AccountState>(cfg, &mut out);
    decl::<serde_json::Value>(cfg, &mut out);
    decl::<depesha_core::account::Security>(cfg, &mut out);
    decl::<depesha_core::account::ServerConfig>(cfg, &mut out);
    decl::<depesha_core::account::Account>(cfg, &mut out);
    decl::<depesha_core::account::Waiting>(cfg, &mut out);
    decl::<depesha_core::account::Signature>(cfg, &mut out);
    decl::<depesha_core::account::AuthMethod>(cfg, &mut out);
    decl::<depesha_core::account::OAuthProvider>(cfg, &mut out);
    decl::<depesha_core::account::EwsConfig>(cfg, &mut out);
    decl::<depesha_core::acl::Rights>(cfg, &mut out);
    decl::<depesha_core::acl::NamespaceFolder>(cfg, &mut out);
    decl::<depesha_core::acl::Namespace>(cfg, &mut out);
    decl::<depesha_core::acl::Owner>(cfg, &mut out);
    decl::<depesha_core::acl::LabelCheck>(cfg, &mut out);
    decl::<depesha_core::acl::FolderProps>(cfg, &mut out);
    decl::<depesha_core::acl::Label>(cfg, &mut out);
    decl::<depesha_core::clear::Emptied>(cfg, &mut out);
    decl::<depesha_core::domain::FolderRole>(cfg, &mut out);
    decl::<depesha_core::domain::Folder>(cfg, &mut out);
    decl::<depesha_core::domain::Flags>(cfg, &mut out);
    decl::<depesha_core::domain::FlagChange>(cfg, &mut out);
    decl::<depesha_core::domain::Addr>(cfg, &mut out);
    decl::<depesha_core::domain::Importance>(cfg, &mut out);
    decl::<depesha_core::domain::BodyFormat>(cfg, &mut out);
    decl::<depesha_core::domain::Act>(cfg, &mut out);
    decl::<depesha_core::domain::ActsOn>(cfg, &mut out);
    decl::<depesha_core::domain::Draft>(cfg, &mut out);
    decl::<depesha_core::domain::OutgoingAttachment>(cfg, &mut out);
    decl::<depesha_core::domain::CachedDraft>(cfg, &mut out);
    decl::<depesha_core::ErrorKind>(cfg, &mut out);
    decl::<depesha_core::message::Summary>(cfg, &mut out);
    decl::<depesha_core::message::Unsubscribe>(cfg, &mut out);
    decl::<depesha_core::message::AttachmentInfo>(cfg, &mut out);
    decl::<depesha_core::message::MessageView>(cfg, &mut out);
    decl::<depesha_core::message::BodyView>(cfg, &mut out);
    decl::<depesha_core::calendar::Notice>(cfg, &mut out);
    decl::<depesha_core::calendar::Method>(cfg, &mut out);
    decl::<depesha_core::calendar::Answer>(cfg, &mut out);
    decl::<depesha_core::calendar::Problem>(cfg, &mut out);
    decl::<depesha_core::calendar::Meeting>(cfg, &mut out);
    decl::<depesha_core::calendar::Wall>(cfg, &mut out);
    decl::<depesha_core::calendar::Party>(cfg, &mut out);
    decl::<depesha_core::calendar::Attendee>(cfg, &mut out);
    decl::<depesha_core::calendar::Role>(cfg, &mut out);
    decl::<depesha_core::calendar::Participation>(cfg, &mut out);
    decl::<depesha_core::calendar::Repeat>(cfg, &mut out);
    decl::<depesha_core::calendar::Frequency>(cfg, &mut out);
    decl::<depesha_core::oauth::OAuthClient>(cfg, &mut out);
    decl::<depesha_core::quota::Quota>(cfg, &mut out);
    decl::<depesha_core::quota::FolderSize>(cfg, &mut out);
    decl::<depesha_core::quota::SizeMethod>(cfg, &mut out);
    decl::<depesha_core::store::OutboxItem>(cfg, &mut out);
    decl::<depesha_core::store::Snooze>(cfg, &mut out);
    decl::<depesha_core::store::FolderInfo>(cfg, &mut out);
    decl::<depesha_core::store::MessageRow>(cfg, &mut out);
    decl::<depesha_core::store::Voice>(cfg, &mut out);
    decl::<depesha_core::store::SortField>(cfg, &mut out);
    decl::<depesha_core::store::SortKey>(cfg, &mut out);
    decl::<depesha_core::store::Pin>(cfg, &mut out);
    decl::<depesha_core::store::SearchTotals>(cfg, &mut out);
    decl::<depesha_core::store::ListQuery>(cfg, &mut out);
    decl::<depesha_core::store::FollowupPlan>(cfg, &mut out);
    decl::<depesha_core::store::FollowupStatus>(cfg, &mut out);
    decl::<depesha_core::store::FollowupFilter>(cfg, &mut out);
    decl::<depesha_core::store::FollowupInfo>(cfg, &mut out);
    decl::<depesha_core::store::Mark>(cfg, &mut out);
    decl::<depesha_core::store::Outgoing>(cfg, &mut out);
    decl::<depesha_core::store::StuckCopy>(cfg, &mut out);
    decl::<depesha_core::store::ServerCaps>(cfg, &mut out);
    decl::<depesha_core::store::EnableAnswer>(cfg, &mut out);
    decl::<depesha_core::store::QuotaSeen>(cfg, &mut out);
    decl::<depesha_core::store::FolderSizes>(cfg, &mut out);
    decl::<depesha_core::store::ServerInfo>(cfg, &mut out);
    decl::<depesha_core::tls::CertWhy>(cfg, &mut out);
    decl::<depesha_core::tls::CertProblem>(cfg, &mut out);
    decl::<depesha_core::unsubscribe::Way>(cfg, &mut out);
    decl::<crate::commands::AccountView>(cfg, &mut out);
    decl::<crate::commands::DetectionView>(cfg, &mut out);
    decl::<crate::commands::EwsDetectionView>(cfg, &mut out);
    decl::<crate::commands::OAuthProviderView>(cfg, &mut out);
    decl::<crate::commands::OpenedMessage>(cfg, &mut out);
    decl::<crate::commands::Unverified>(cfg, &mut out);
    decl::<crate::actions::Moved>(cfg, &mut out);
    decl::<crate::commands::LabelCount>(cfg, &mut out);
    decl::<crate::commands::Counters>(cfg, &mut out);
    decl::<crate::commands::UnsubscribePlan>(cfg, &mut out);
    decl::<crate::commands::Unsubscribed>(cfg, &mut out);
    decl::<crate::commands::AttachmentSource>(cfg, &mut out);
    decl::<crate::commands::SavedAll>(cfg, &mut out);
    decl::<crate::commands::ComposeDraft>(cfg, &mut out);
    decl::<crate::config::Settings>(cfg, &mut out);
    decl::<crate::config::Keybindings>(cfg, &mut out);
    decl::<crate::config::Template>(cfg, &mut out);
    decl::<crate::empty::FolderCount>(cfg, &mut out);
    decl::<crate::error::CmdError>(cfg, &mut out);
    decl::<crate::meeting_answers::UnsentAnswer>(cfg, &mut out);
    decl::<crate::commands::MeetingLetter>(cfg, &mut out);
    decl::<crate::server::ServerView>(cfg, &mut out);
    decl::<crate::server::QuotaView>(cfg, &mut out);
    decl::<crate::server::Estimate>(cfg, &mut out);
    decl::<crate::state::AccountStatus>(cfg, &mut out);
    decl::<crate::tasks::Task>(cfg, &mut out);
    decl::<crate::tasks::AccountSync>(cfg, &mut out);
    decl::<crate::updater::Install>(cfg, &mut out);
    decl::<crate::updater::UpdateStatus>(cfg, &mut out);
    decl::<crate::extensions::Text>(cfg, &mut out);
    decl::<crate::extensions::Command>(cfg, &mut out);
    decl::<crate::extensions::Contributes>(cfg, &mut out);
    decl::<crate::extensions::Manifest>(cfg, &mut out);
    decl::<crate::extensions::Installed>(cfg, &mut out);
    decl::<crate::extensions::Grant>(cfg, &mut out);
    decl::<crate::extensions::Preview>(cfg, &mut out);
    decl::<crate::extensions::Previous>(cfg, &mut out);
    decl::<crate::commands::OAuthGrantView>(cfg, &mut out);
    out
}

/// What the calendar plugin gets from its backend.
fn calendar(cfg: &Config) -> Decls {
    let mut out = Decls::default();
    decl::<depesha_calendar::Event>(cfg, &mut out);
    decl::<depesha_calendar::Mine>(cfg, &mut out);
    decl::<crate::calendar::Span>(cfg, &mut out);
    decl::<crate::calendar::Failed>(cfg, &mut out);
    decl::<crate::calendar::CalendarOf>(cfg, &mut out);
    decl::<crate::calendar::Kind>(cfg, &mut out);
    decl::<crate::calendar::State>(cfg, &mut out);
    decl::<crate::calendar::Status>(cfg, &mut out);
    decl::<crate::calendar_remind::Reminder>(cfg, &mut out);
    decl::<crate::commands::MeetingLetter>(cfg, &mut out);
    decl::<crate::error::CmdError>(cfg, &mut out);
    decl::<depesha_core::ErrorKind>(cfg, &mut out);
    decl::<depesha_core::tls::CertProblem>(cfg, &mut out);
    decl::<depesha_core::tls::CertWhy>(cfg, &mut out);
    out
}

/// What the plugin of agents gets from its backend.
fn mcp(cfg: &Config) -> Decls {
    let mut out = Decls::default();
    decl::<crate::mcp::McpState>(cfg, &mut out);
    decl::<crate::mcp::McpStatus>(cfg, &mut out);
    decl::<crate::mcp::McpClient>(cfg, &mut out);
    decl::<crate::mcp::McpEntry>(cfg, &mut out);
    decl::<crate::mcp::McpOutcome>(cfg, &mut out);
    decl::<crate::mcp::DraftCopy>(cfg, &mut out);
    decl::<crate::mcp::McpQuestion>(cfg, &mut out);
    decl::<crate::mcp::Question>(cfg, &mut out);
    decl::<crate::mcp::QuestionKind>(cfg, &mut out);
    decl::<crate::mcp::ChangeShown>(cfg, &mut out);
    decl::<crate::mcp::SignInPart>(cfg, &mut out);
    decl::<crate::mcp::Shown>(cfg, &mut out);
    decl::<crate::mcp::McpMoved>(cfg, &mut out);
    decl::<crate::mcp::MovedTo>(cfg, &mut out);
    decl::<crate::mcp::MovedFolder>(cfg, &mut out);
    decl::<crate::mcp::McpErased>(cfg, &mut out);
    decl::<crate::mcp::McpSet>(cfg, &mut out);
    decl::<crate::mcp::McpDraft>(cfg, &mut out);
    decl::<crate::mcp::McpSend>(cfg, &mut out);
    decl::<crate::mcp::McpUnmade>(cfg, &mut out);
    decl::<crate::mcp::McpKeys<'static>>(cfg, &mut out);
    decl::<depesha_mcp::Right>(cfg, &mut out);
    decl::<depesha_mcp::SetNote>(cfg, &mut out);
    decl::<depesha_mcp::SignatureChange>(cfg, &mut out);
    decl::<depesha_mcp::PluginSwitch>(cfg, &mut out);
    decl::<depesha_mcp::SentTo>(cfg, &mut out);
    out
}

fn config() -> Config {
    // `i64` timestamps travel as JSON numbers: they are far below 2^53.
    Config::new().with_large_int("number")
}

/// A whole generated file, as one string.
fn render(file: &File) -> String {
    let mut text = String::from(
        "// Generated from the Rust structs by `scripts/gen-types.sh` (#143). Do not edit by hand:\n\
         // change the Rust type and run the script; the test `generated_types_are_current` checks it.\n\n",
    );
    if !file.imports.is_empty() {
        let names = file.imports.join(", ");
        text.push_str(&format!("import type {{ {names} }} from \"@depesha/plugin-api\";\n\n"));
    }
    for d in (file.types)(&config()).declared.values() {
        text.push_str(d);
        text.push_str("\n\n");
    }
    text
}

/// Whether the committed file is what the Rust types give; the error says how to mend it.
fn check(path: &str, have: &str, want: &str) -> Result<(), String> {
    if have == want {
        return Ok(());
    }
    let line = have
        .lines()
        .zip(want.lines())
        .position(|(h, w)| h != w)
        .map_or(have.lines().count().min(want.lines().count()) + 1, |n| n + 1);
    Err(format!(
        "{path} is not what the Rust types give (first difference at line {line}): \
         run scripts/gen-types.sh and commit the file"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/..");

    #[test]
    fn generated_types_are_current() {
        let update = std::env::var_os("UPDATE_TYPES").is_some();
        let mut stale = Vec::new();
        for file in FILES {
            let path = std::path::Path::new(ROOT).join(file.path);
            let want = render(file);
            if update {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, &want).unwrap();
                continue;
            }
            let have = std::fs::read_to_string(&path).unwrap_or_default();
            stale.extend(check(file.path, &have, &want).err());
        }
        assert!(stale.is_empty(), "{}", stale.join("\n"));
    }

    /// A field changed in Rust makes the committed file stale, and the check says so.
    #[test]
    fn a_changed_field_fails_the_check() {
        #[derive(TS)]
        #[ts(rename = "Probe")]
        #[allow(dead_code, reason = "a probe: the struct exists for the type generated from it")]
        struct Before {
            subject: String,
        }
        #[derive(TS)]
        #[ts(rename = "Probe")]
        #[allow(dead_code, reason = "a probe: the struct exists for the type generated from it")]
        struct After {
            subject: String,
            sent: Option<i64>,
        }
        let cfg = Config::new().with_large_int("number");
        let mut committed = Decls::default();
        decl::<Before>(&cfg, &mut committed);
        let mut changed = Decls::default();
        decl::<After>(&cfg, &mut changed);
        let have: String = committed.declared.values().cloned().collect();
        let want: String = changed.declared.values().cloned().collect();
        assert!(check("a.ts", &have, &have).is_ok());
        let why = check("a.ts", &have, &want).unwrap_err();
        assert!(why.starts_with("a.ts ") && why.contains("line 1"), "{why}");
        assert!(why.contains("scripts/gen-types.sh"), "{why}");
    }

    /// Two Rust types that come out under one TypeScript name would overwrite each other in the
    /// file: that is an error, not a quiet loss of one.
    #[test]
    #[should_panic(expected = "два типа с именем Probe")]
    fn two_types_with_one_name_fail() {
        #[derive(TS)]
        #[ts(rename = "Probe")]
        #[allow(dead_code, reason = "a probe: the struct exists for the type generated from it")]
        struct First {
            a: u8,
        }
        #[derive(TS)]
        #[ts(rename = "Probe")]
        #[allow(dead_code, reason = "a probe: the struct exists for the type generated from it")]
        struct Second {
            b: u8,
        }
        let cfg = Config::new();
        let mut out = Decls::default();
        decl::<First>(&cfg, &mut out);
        decl::<Second>(&cfg, &mut out);
    }

    /// A type used inside a listed one is listed or imported too, or the file would name a type it
    /// does not know.
    #[test]
    fn every_type_a_file_uses_is_declared_or_imported_in_it() {
        for file in FILES {
            let types = (file.types)(&config());
            let imported = |n: &str| file.imports.contains(&n);
            let missing: Vec<_> = types
                .used
                .iter()
                .filter(|n| !types.declared.contains_key(*n) && !imported(n))
                .collect();
            assert!(missing.is_empty(), "{}: add to its list: {missing:?}", file.path);
            for name in file.imports {
                assert!(
                    types.used.contains(*name),
                    "{}: {name} is imported and not used",
                    file.path
                );
                assert!(
                    !types.declared.contains_key(*name),
                    "{}: {name} is declared and imported",
                    file.path
                );
            }
        }
    }
}
