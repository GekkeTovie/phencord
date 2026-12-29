use phencord_sdk::{
   ChordKey,
   Grant,
   GrantV2,
   ImplementedHooks,
   KeyChord,
   KeyModifiers,
   KeybindEvent,
   SettingValue,
   UiActionEvent,
   UiElement,
   UiLeafElement,
   UiLeafTarget,
   UiNodeSnapshot,
   UiOp,
   testing::TestHarnessV2,
};

use super::*;

const OWLS: u64 = 100_000_000_000_000_001;
const GARDEN: u64 = 100_000_000_000_000_002;
const OWLS_ID: &str = "100000000000000001";
const GARDEN_ID: &str = "100000000000000002";

fn node(name: &str, number: Option<u64>, matched: u16) -> UiNodeSnapshot {
   UiNodeSnapshot {
      node_handle:        0,
      matched_target_idx: matched,
      id_name:            Some(name.to_owned()),
      id_number:          number,
      automation_id:      None,
      label:              None,
      child_count:        0,
      background_rgba:    None,
      view_id:            None,
      nearest_id:         None,
      ancestors:          Vec::new(),
   }
}

fn open_server(h: &mut TestHarnessV2<ChannelListCollapse>, guild: u64) {
   assert!(
      h.dispatch_ui(&node(CHANNEL_LIST_BOX_ID, Some(guild), TARGET_CHANNEL_LIST))
         .is_empty()
   );
}

fn open_dms(h: &mut TestHarnessV2<ChannelListCollapse>) {
   assert!(
      h.dispatch_ui(&node(DM_LIST_BOX_ID, None, TARGET_DM_LIST))
         .is_empty()
   );
}

fn header_ops(h: &mut TestHarnessV2<ChannelListCollapse>) -> Vec<UiOp> {
   h.dispatch_ui(&node(CHANNEL_HEADER_ID, None, TARGET_HEADER))
}

fn channels_hidden(h: &mut TestHarnessV2<ChannelListCollapse>) -> bool {
   h.dispatch_ui(&node(CHANNELS_ID, None, TARGET_CHANNELS)) == vec![UiOp::Hide]
}

fn resize_handle_hidden(h: &mut TestHarnessV2<ChannelListCollapse>) -> bool {
   h.dispatch_ui(&node(CHANNEL_SIDEBAR_ID, None, TARGET_CHANNEL_SIDEBAR)) == vec![UiOp::Hide]
}

fn user_panels_hidden(h: &mut TestHarnessV2<ChannelListCollapse>) -> bool {
   h.dispatch_ui(&node(USER_PANELS_HOST_ID, None, TARGET_USER_PANELS_HOST)) == vec![UiOp::Hide]
}

/// Asserts that host-driven sidebar collapse is active and leaves `channels`
/// unhidden so `channel-list-box` keeps drawing across server switches.
fn assert_host_collapsed(h: &mut TestHarnessV2<ChannelListCollapse>) {
   assert!(h.host().sidebar_collapsed);
   assert!(user_panels_hidden(h));
   assert!(resize_handle_hidden(h));
   assert!(!channels_hidden(h));
}

fn assert_fully_open(h: &mut TestHarnessV2<ChannelListCollapse>) {
   assert!(!h.host().sidebar_collapsed);
   assert!(!user_panels_hidden(h));
   assert!(!resize_handle_hidden(h));
   assert!(!channels_hidden(h));
}

fn toggle_action() -> UiActionEvent {
   UiActionEvent {
      action_id:    ACTION_TOGGLE.to_owned(),
      target_id:    None,
      payload_json: None,
   }
}

fn button_tooltip(ops: &[UiOp]) -> Option<String> {
   match ops {
      [UiOp::PushElement(UiElement::Leaf(UiLeafElement::IconButton(button)))] => {
         Some(button.tooltip.clone().unwrap_or_default())
      },
      _ => None,
   }
}

#[test]
fn manifest_matches_catalog() {
   let m = ChannelListCollapse::manifest_v2();
   assert_eq!(m.base.abi_version, 2);
   assert_eq!(m.base.id, "channelListCollapse");
   assert_eq!(m.base.name, "ChannelListCollapse");
   assert_eq!(m.base.authors, vec!["GekkeTovie"]);
   assert_eq!(m.base.tags, vec!["Appearance", "Servers", "Shortcuts"]);
   assert!(!m.base.default_enabled);
   assert!(!m.base.requires_restart);
   assert_eq!(m.base.needs, vec![Grant::LocalStore, Grant::UiSurface]);
   assert_eq!(m.needs_v2, vec![GrantV2::UiTapLayout, GrantV2::Keybind]);
   assert_eq!(
      m.hooks,
      ImplementedHooks::UI_LAYOUT | ImplementedHooks::UI_ACTION | ImplementedHooks::KEYBIND
   );
   assert_eq!(collapse_targets(), vec![
      UiTarget::Leaf(UiLeafTarget::IdOrAutomation(CHANNEL_HEADER_ID.to_owned())),
      UiTarget::Leaf(UiLeafTarget::Id(CHANNEL_LIST_BOX_ID.to_owned())),
      UiTarget::Leaf(UiLeafTarget::Id(DM_LIST_BOX_ID.to_owned())),
      UiTarget::Leaf(UiLeafTarget::Id(CHANNELS_ID.to_owned())),
      UiTarget::Leaf(UiLeafTarget::Id(CHANNEL_SIDEBAR_ID.to_owned())),
      UiTarget::Leaf(UiLeafTarget::Id(USER_PANELS_HOST_ID.to_owned())),
   ]);
   assert!(
      !collapse_targets()
         .iter()
         .any(|t| matches!(t, UiTarget::Leaf(UiLeafTarget::Id(id)) if id == "sidebar-nav")),
      "sidebar-nav must never be targeted or hidden"
   );
}

#[test]
fn enable_registers_targets_keybind_and_probes_host_hooks() {
   let mut h = TestHarnessV2::<ChannelListCollapse>::new();
   h.enable().unwrap();
   assert_eq!(h.host().ui_targets, collapse_targets());
   assert_eq!(h.host().keybinds, vec![KeyChord {
      key:       ChordKey::Backspace,
      modifiers: KeyModifiers::CTRL | KeyModifiers::SHIFT,
   },]);
   // `apply_enable` must probe the host with `set_sidebar_collapsed(false)` so
   // hook availability is known before any click.
   assert_eq!(h.host().sidebar_collapse_calls, vec![false]);
   assert!(!h.host().sidebar_collapsed);

   h.disable();
   assert!(h.host().ui_targets.is_empty());
   assert!(h.host().keybinds.is_empty());
   assert!(!h.host().sidebar_collapsed);
}

#[test]
fn the_button_collapses_and_opens_the_channel_list_of_one_server() {
   let mut h = TestHarnessV2::<ChannelListCollapse>::new();
   h.enable().unwrap();
   open_server(&mut h, OWLS);

   // Open: button offers to hide, nothing is hidden yet.
   assert_eq!(
      button_tooltip(&header_ops(&mut h)),
      Some("Hide channel list".to_owned())
   );
   assert_fully_open(&mut h);

   h.dispatch_ui_action(&toggle_action());
   assert_eq!(
      button_tooltip(&header_ops(&mut h)),
      Some("Show channel list".to_owned())
   );
   assert_host_collapsed(&mut h);

   // The other server keeps its own list open.
   open_server(&mut h, GARDEN);
   assert_fully_open(&mut h);
   assert_eq!(
      button_tooltip(&header_ops(&mut h)),
      Some("Hide channel list".to_owned())
   );

   // Going back to the first server shows it collapsed again.
   open_server(&mut h, OWLS);
   assert_host_collapsed(&mut h);

   // A second click opens it again.
   h.dispatch_ui_action(&toggle_action());
   assert_fully_open(&mut h);
}

#[test]
fn switching_from_a_collapsed_server_to_an_open_one_and_back_updates_active_guild() {
   let mut h = TestHarnessV2::<ChannelListCollapse>::new();
   h.enable().unwrap();

   // Collapse server A (`OWLS`).
   open_server(&mut h, OWLS);
   h.dispatch_ui_action(&toggle_action());
   assert_host_collapsed(&mut h);
   assert_eq!(h.plugin().active_guild(), Some(OWLS_ID));

   // In Discord Phoenix, hiding `channels` or `sidebar-nav` suppresses child
   // layout, so `channel-list-box` would never draw when switching to server B.
   // Model that parent-child rule explicitly: deliver `channel-list-box` for
   // server B only if `channels` was NOT hidden.
   if !channels_hidden(&mut h) {
      open_server(&mut h, GARDEN);
   }

   assert_eq!(h.plugin().active_guild(), Some(GARDEN_ID));
   assert_fully_open(&mut h);
   assert_eq!(
      button_tooltip(&header_ops(&mut h)),
      Some("Hide channel list".to_owned())
   );

   // Toggling on server B must change server B's memory and leave server A
   // collapsed.
   h.dispatch_ui_action(&toggle_action());
   assert!(h.plugin().is_collapsed(GARDEN_ID));
   assert!(h.plugin().is_collapsed(OWLS_ID));
   assert_host_collapsed(&mut h);

   // Open server B again, then switch back to server A: A must still be
   // collapsed and B must stay open.
   h.dispatch_ui_action(&toggle_action());
   assert!(!h.plugin().is_collapsed(GARDEN_ID));
   assert!(h.plugin().is_collapsed(OWLS_ID));
   assert_fully_open(&mut h);

   if !channels_hidden(&mut h) {
      open_server(&mut h, OWLS);
   }
   assert_eq!(h.plugin().active_guild(), Some(OWLS_ID));
   assert_host_collapsed(&mut h);
   assert_eq!(
      button_tooltip(&header_ops(&mut h)),
      Some("Show channel list".to_owned())
   );

   // Switching from collapsed server A to DMs opens the column, and returning
   // to A collapses it again.
   open_dms(&mut h);
   assert_eq!(h.plugin().active_guild(), None);
   assert_fully_open(&mut h);

   if !channels_hidden(&mut h) {
      open_server(&mut h, OWLS);
   }
   assert_eq!(h.plugin().active_guild(), Some(OWLS_ID));
   assert_host_collapsed(&mut h);
}

#[test]
fn the_shortcut_toggles_and_other_keys_do_not() {
   let mut h = TestHarnessV2::<ChannelListCollapse>::new();
   h.enable().unwrap();
   open_server(&mut h, GARDEN);

   h.dispatch_keybind(&KeybindEvent {
      chord:         KeyChord {
         key:       ChordKey::F8,
         modifiers: KeyModifiers::EMPTY,
      },
      gesture_token: 1,
   });
   assert_fully_open(&mut h);

   let chord = chord_for("ctrl-shift-backspace").unwrap();
   h.dispatch_keybind(&KeybindEvent {
      chord,
      gesture_token: 2,
   });
   assert_host_collapsed(&mut h);
   h.dispatch_keybind(&KeybindEvent {
      chord,
      gesture_token: 3,
   });
   assert_fully_open(&mut h);
}

#[test]
fn direct_messages_are_not_collapsed() {
   let mut h = TestHarnessV2::<ChannelListCollapse>::new();
   h.enable().unwrap();
   open_server(&mut h, OWLS);
   h.dispatch_ui_action(&toggle_action());
   assert_host_collapsed(&mut h);

   open_dms(&mut h);
   assert_fully_open(&mut h);
   assert!(header_ops(&mut h).is_empty());
   h.dispatch_ui_action(&toggle_action());
   assert_fully_open(&mut h);
}

#[test]
fn the_button_can_be_hidden_in_the_settings() {
   let mut h = TestHarnessV2::<ChannelListCollapse>::new();
   h.enable().unwrap();
   open_server(&mut h, OWLS);
   h.set_setting("showButton", SettingValue::Bool(false));
   assert!(header_ops(&mut h).is_empty());
   // The shortcut still works.
   h.dispatch_ui_action(&toggle_action());
   assert_host_collapsed(&mut h);
}

#[test]
fn the_channel_list_alone_can_be_collapsed() {
   let mut h = TestHarnessV2::<ChannelListCollapse>::new();
   h.enable().unwrap();
   open_server(&mut h, OWLS);
   h.set_setting(
      "collapseTarget",
      SettingValue::String("channels".to_owned()),
   );
   h.dispatch_ui_action(&toggle_action());
   assert!(channels_hidden(&mut h));
   // Channel list only: the user panel and resize handle stay and the outer
   // sidebar is not collapsed.
   assert!(!resize_handle_hidden(&mut h));
   assert!(!user_panels_hidden(&mut h));
   assert!(!h.host().sidebar_collapsed);
}

#[test]
fn without_host_collapse_only_the_channel_list_hides_and_servers_still_switch() {
   let mut h = TestHarnessV2::<ChannelListCollapse>::new();
   h.host_mut().sidebar_collapse_unavailable = true;
   h.enable().unwrap();
   assert_eq!(h.host().sidebar_collapse_calls, vec![false]);

   open_server(&mut h, OWLS);
   h.dispatch_ui_action(&toggle_action());
   // No host layout collapse: only `channels` hides; `channel-list-box`, the
   // user panel and the resize handle stay visible.
   assert!(channels_hidden(&mut h));
   assert!(!resize_handle_hidden(&mut h));
   assert!(!user_panels_hidden(&mut h));
   assert!(!h.host().sidebar_collapsed);

   // Switching to an open server and back still tracks each server cleanly.
   open_server(&mut h, GARDEN);
   assert_eq!(h.plugin().active_guild(), Some(GARDEN_ID));
   assert!(!channels_hidden(&mut h));
   open_server(&mut h, OWLS);
   assert_eq!(h.plugin().active_guild(), Some(OWLS_ID));
   assert!(channels_hidden(&mut h));
}

#[test]
fn disable_releases_active_host_collapse() {
   let mut h = TestHarnessV2::<ChannelListCollapse>::new();
   h.enable().unwrap();
   open_server(&mut h, OWLS);
   h.dispatch_ui_action(&toggle_action());
   assert_host_collapsed(&mut h);

   h.disable();
   assert!(!h.host().sidebar_collapsed);
   assert_eq!(h.host().sidebar_collapse_calls, vec![false, true, false]);
}

#[test]
fn the_shortcut_can_be_changed_or_turned_off() {
   let mut h = TestHarnessV2::<ChannelListCollapse>::new();
   h.enable().unwrap();
   open_server(&mut h, OWLS);

   h.set_setting("shortcut", SettingValue::String("f8".to_owned()));
   assert_eq!(h.host().keybinds, vec![KeyChord {
      key:       ChordKey::F8,
      modifiers: KeyModifiers::EMPTY,
   },]);

   h.set_setting("shortcut", SettingValue::String("off".to_owned()));
   assert!(h.host().keybinds.is_empty());
   h.dispatch_keybind(&KeybindEvent {
      chord:         KeyChord {
         key:       ChordKey::F8,
         modifiers: KeyModifiers::EMPTY,
      },
      gesture_token: 1,
   });
   assert_fully_open(&mut h);
}

#[test]
fn the_choice_survives_a_restart_per_server() {
   let mut h = TestHarnessV2::<ChannelListCollapse>::new();
   h.enable().unwrap();
   open_server(&mut h, OWLS);
   h.dispatch_ui_action(&toggle_action());
   open_server(&mut h, GARDEN);
   h.dispatch_ui_action(&toggle_action());
   h.dispatch_ui_action(&toggle_action());
   let stored = h.host().v1.store.get(STORE_KEY).cloned().unwrap();
   assert_eq!(parse_store(&stored), BTreeSet::from([OWLS_ID.to_owned()]));
   assert_eq!(stored, OWLS_ID);
   h.disable();

   // A new session with the same store opens OWLS collapsed.
   let mut again = TestHarnessV2::<ChannelListCollapse>::new();
   again
      .host_mut()
      .v1
      .store
      .insert(STORE_KEY.to_owned(), stored);
   again.enable().unwrap();
   open_server(&mut again, OWLS);
   assert_host_collapsed(&mut again);
   open_server(&mut again, GARDEN);
   assert_fully_open(&mut again);
}

#[test]
fn the_store_keeps_only_server_ids_and_is_bounded() {
   assert_eq!(
      parse_store("100000000000000001, nope, 123, 100000000000000002,,100000000000000001"),
      BTreeSet::from([OWLS_ID.to_owned(), GARDEN_ID.to_owned()])
   );
   assert!(parse_store("").is_empty());
   let many = (0..MAX_COLLAPSED_GUILDS as u64 + 5)
      .map(|i| format!("{}", 10_000_000_000_000_000_u64 + i))
      .collect::<Vec<_>>()
      .join(",");
   assert_eq!(parse_store(&many).len(), MAX_COLLAPSED_GUILDS);
   let set = BTreeSet::from([OWLS_ID.to_owned()]);
   assert_eq!(parse_store(&serialize_store(&set)), set);
}
