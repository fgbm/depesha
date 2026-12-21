//! Whether a built-in plugin is on: the one rule of the backend, the same as the window's plugin
//! host follows (src/plugin-host/host.svelte.ts).

use depesha_mcp::{BuiltinPlugin, builtin_plugins};

use crate::config::Settings;

fn known(id: &str) -> Option<&'static BuiltinPlugin> {
    builtin_plugins()?.iter().find(|p| p.id == id)
}

/// An id that `plugins/builtin.json` does not name is off.
pub fn enabled(settings: &Settings, id: &str) -> bool {
    known(id).is_some_and(|plugin| {
        if plugin.default_off {
            settings.enabled_plugins.contains(&plugin.id)
        } else {
            !settings.disabled_plugins.contains(&plugin.id)
        }
    })
}

/// Changes the one list that decides the plugin, as `setEnabled` in src/plugin-host/host.svelte.ts
/// does. An unknown id changes nothing.
pub fn switch(settings: &mut Settings, id: &str, on: bool) {
    let Some(plugin) = known(id) else {
        return;
    };
    let list = if plugin.default_off {
        &mut settings.enabled_plugins
    } else {
        &mut settings.disabled_plugins
    };
    list.retain(|id| id != &plugin.id);
    if on == plugin.default_off {
        list.push(plugin.id.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_built_in_plugin_starts_as_its_default_and_switches_both_ways() {
        for plugin in builtin_plugins().unwrap() {
            let mut settings = Settings::default();
            let id = plugin.id.as_str();
            assert_eq!(enabled(&settings, id), !plugin.default_off, "{id}");
            for on in [plugin.default_off, !plugin.default_off, plugin.default_off] {
                switch(&mut settings, id, on);
                assert_eq!(enabled(&settings, id), on, "{id}");
            }
        }
    }

    #[test]
    fn an_unknown_plugin_is_off_and_is_not_listed() {
        let mut settings = Settings::default();
        assert!(!enabled(&settings, "no-such-plugin"));
        switch(&mut settings, "no-such-plugin", true);
        assert!(!enabled(&settings, "no-such-plugin"));
        assert_eq!(settings, Settings::default());
    }
}
