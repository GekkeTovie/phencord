use phencord_common::health::HookState;
use phencord_hook::HookError;
use phencord_sigscan::SidebarCollapseSigs;

use super::*;

fn sample_sigs() -> SidebarCollapseSigs {
   SidebarCollapseSigs {
      width_rva:    0x700_B6B4,
      end_drag_rva: 0x700_B758,
      rail_rva:     0x94C_178C,
      border:       1.0,
   }
}

#[test]
fn effective_width_respects_collapsed_saving_rail_and_border() {
   // Open: always real width regardless of rail/border.
   assert_eq!(effective_width(false, false, 240.0, 72.0, 1.0), 240.0);
   assert_eq!(effective_width(false, true, 240.0, 72.0, 1.0), 240.0);

   // Collapsed and not saving: rail + border (makes column = width - rail -
   // border = 0.0).
   assert_eq!(effective_width(true, false, 240.0, 72.0, 1.0), 73.0);
   assert_eq!(effective_width(true, false, 240.0, 64.0, 1.0), 65.0);
   assert_eq!(effective_width(true, false, 240.0, 80.0, 2.5), 82.5);

   // Collapsed while `end_drag` is saving: must see real width so settings are
   // never overwritten with the collapsed rail width.
   assert_eq!(effective_width(true, true, 240.0, 72.0, 1.0), 240.0);
   assert_eq!(effective_width(true, true, 312.5, 64.0, 1.0), 312.5);
}

#[test]
fn saving_guard_tracks_nested_end_drag_calls() {
   assert!(!is_saving());
   {
      let _outer = SavingGuard::enter();
      assert!(is_saving());
      {
         let _inner = SavingGuard::enter();
         assert!(is_saving());
      }
      assert!(is_saving());
   }
   assert!(!is_saving());
}

#[test]
fn init_and_unrelated_revoke_attach_zero_hooks() {
   let mut ctrl = Controller::new();
   ctrl.init(0x1_0000_0000, sample_sigs());
   assert_eq!(ctrl.status(), AttachStatus::Idle);
   assert!(!ctrl.collapsed());

   // Revoking unrelated plugins must never attach hooks or flip status.
   assert!(!ctrl.clear_plugin("clearURLs"));
   assert_eq!(ctrl.status(), AttachStatus::Idle);

   let mut calls = 0usize;
   let res = ctrl.flush_with(|_, _, _, _| {
      calls += 1;
      Ok(())
   });
   assert_eq!(calls, 0);
   assert!(!res.need_redraw);
   assert!(!res.still_pending);
   assert_eq!(res.health, None);
   assert_eq!(ctrl.status(), AttachStatus::Idle);
}

#[test]
fn unconfigured_controller_rejects_requests_and_attaches_nothing() {
   let mut ctrl = Controller::new();
   assert_eq!(ctrl.status(), AttachStatus::Unconfigured);
   assert_eq!(
      ctrl.set_collapsed("channelListCollapse", false),
      (false, false)
   );
   assert_eq!(
      ctrl.set_collapsed("channelListCollapse", true),
      (false, false)
   );
   let mut calls = 0usize;
   let res = ctrl.flush_with(|_, _, _, _| {
      calls += 1;
      Ok(())
   });
   assert_eq!(calls, 0);
   assert!(!res.need_redraw);
   assert!(!res.still_pending);
   assert_eq!(res.health, None);
}

#[test]
fn enable_probe_attaches_end_drag_first_then_width_and_reports_active() {
   let base = 0x1_0000_0000usize;
   let sigs = sample_sigs();
   let mut ctrl = Controller::new();
   ctrl.init(base, sigs.clone());

   // Plugin calls `set_sidebar_collapsed(false)` during `apply_enable`.
   assert_eq!(
      ctrl.set_collapsed("channelListCollapse", false),
      (true, true)
   );
   assert_eq!(ctrl.status(), AttachStatus::Pending);
   assert!(!ctrl.collapsed());

   let mut log = Vec::new();
   let res = ctrl.flush_with(|slot, addr, rail_addr, border| {
      log.push((slot, addr, rail_addr, border));
      Ok(())
   });
   assert_eq!(log, vec![
      (
         HookSlot::EndDrag,
         base + sigs.end_drag_rva as usize,
         base + sigs.rail_rva as usize,
         1.0
      ),
      (
         HookSlot::Width,
         base + sigs.width_rva as usize,
         base + sigs.rail_rva as usize,
         1.0
      ),
   ]);
   assert_eq!(ctrl.status(), AttachStatus::Active);
   assert!(ctrl.end_drag_attached());
   assert!(ctrl.width_attached());
   assert!(!res.need_redraw);
   assert!(!res.still_pending);
   assert_eq!(
      res.health,
      Some((HookState::Active, "hooks active".to_owned()))
   );
}

#[test]
fn busy_retries_on_next_flush_without_rolling_back_end_drag_or_failing() {
   let mut ctrl = Controller::new();
   ctrl.init(0x1_0000_0000, sample_sigs());
   assert_eq!(
      ctrl.set_collapsed("channelListCollapse", false),
      (true, true)
   );

   // Attempt 1: `end_drag` is busy -> stays Pending, not Failed, no health
   // error.
   let mut slots = Vec::new();
   let r1 = ctrl.flush_with(|slot, addr, _, _| {
      slots.push(slot);
      Err(HookError::Busy { addr })
   });
   assert_eq!(slots, vec![HookSlot::EndDrag]);
   assert_eq!(ctrl.status(), AttachStatus::Pending);
   assert!(!ctrl.end_drag_attached());
   assert!(r1.still_pending);
   assert_eq!(r1.health, None);

   // Attempt 2: `end_drag` succeeds, `width` is busy -> keeps `end_drag`
   // attached and stays Pending for the next flush.
   slots.clear();
   let r2 = ctrl.flush_with(|slot, addr, _, _| {
      slots.push(slot);
      match slot {
         HookSlot::EndDrag => Ok(()),
         HookSlot::Width => Err(HookError::Busy { addr }),
      }
   });
   assert_eq!(slots, vec![HookSlot::EndDrag, HookSlot::Width]);
   assert_eq!(ctrl.status(), AttachStatus::Pending);
   assert!(ctrl.end_drag_attached());
   assert!(!ctrl.width_attached());
   assert!(r2.still_pending);
   assert_eq!(r2.health, None);

   // Plugin toggles collapse while width retry is still pending: accepted and
   // remembered so the successful retry requests a redraw.
   assert_eq!(
      ctrl.set_collapsed("channelListCollapse", true),
      (true, true)
   );
   assert!(ctrl.collapsed());

   // Attempt 3: only `width` is attempted (`end_drag` was never rolled back).
   slots.clear();
   let r3 = ctrl.flush_with(|slot, _, _, _| {
      slots.push(slot);
      Ok(())
   });
   assert_eq!(slots, vec![HookSlot::Width]);
   assert_eq!(ctrl.status(), AttachStatus::Active);
   assert!(ctrl.end_drag_attached());
   assert!(ctrl.width_attached());
   assert!(r3.need_redraw);
   assert!(!r3.still_pending);
   assert_eq!(
      r3.health,
      Some((HookState::Active, "hooks active".to_owned()))
   );
}

#[test]
fn permanent_width_failure_keeps_end_drag_attached_and_reports_unavailable() {
   let mut ctrl = Controller::new();
   ctrl.init(0x1_0000_0000, sample_sigs());
   assert_eq!(
      ctrl.set_collapsed("channelListCollapse", false),
      (true, true)
   );

   let res = ctrl.flush_with(|slot, addr, _, _| {
      match slot {
         HookSlot::EndDrag => Ok(()),
         HookSlot::Width => Err(HookError::UnsupportedInstruction { addr, word: 0 }),
      }
   });
   assert_eq!(ctrl.status(), AttachStatus::Failed);
   // `end_drag` must remain attached (no drop / no rollback).
   assert!(ctrl.end_drag_attached());
   assert!(!ctrl.width_attached());
   assert!(!res.still_pending);
   assert!(matches!(res.health, Some((HookState::Failed, ref s)) if s.contains("width hook")));

   // Subsequent plugin requests fail honestly with Unavailable (`false`) so the
   // plugin falls back to hiding only the channel list.
   assert_eq!(
      ctrl.set_collapsed("channelListCollapse", true),
      (false, false)
   );
   assert!(!ctrl.collapsed());

   let mut retries = 0usize;
   let after = ctrl.flush_with(|_, _, _, _| {
      retries += 1;
      Ok(())
   });
   assert_eq!(retries, 0);
   assert!(!after.still_pending);
   assert_eq!(after.health, None);
}

#[test]
fn multiple_holders_and_clear_plugin_release_state_and_request_redraw() {
   let mut ctrl = Controller::new();
   ctrl.init(0x1_0000_0000, sample_sigs());
   assert_eq!(ctrl.set_collapsed("pluginA", false), (true, true));
   let init_res = ctrl.flush_with(|_, _, _, _| Ok(()));
   assert_eq!(ctrl.status(), AttachStatus::Active);
   assert!(!init_res.need_redraw);

   // Plugin A collapses -> collapsed=true, redraw needed.
   assert_eq!(ctrl.set_collapsed("pluginA", true), (true, true));
   assert!(ctrl.collapsed());
   let mut attach_calls = 0usize;
   let r1 = ctrl.flush_with(|_, _, _, _| {
      attach_calls += 1;
      Ok(())
   });
   assert_eq!(attach_calls, 0);
   assert!(r1.need_redraw);

   // Repeated identical set does not demand another redraw.
   assert_eq!(ctrl.set_collapsed("pluginA", true), (true, false));

   // Plugin B also holds collapse.
   assert_eq!(ctrl.set_collapsed("pluginB", true), (true, false));
   assert!(ctrl.collapsed());

   // Disabling A leaves collapse held by B without a redraw.
   assert!(!ctrl.clear_plugin("pluginA"));
   assert!(ctrl.collapsed());

   // Disabling B releases collapse completely and requests a redraw.
   assert!(ctrl.clear_plugin("pluginB"));
   assert!(!ctrl.collapsed());
   let r2 = ctrl.flush_with(|_, _, _, _| {
      attach_calls += 1;
      Ok(())
   });
   assert_eq!(attach_calls, 0);
   assert!(r2.need_redraw);
}

#[test]
fn module_level_fast_path_reports_idle_without_touching_hooks() {
   assert!(!has_pending());
   assert!(!flush_pending());
}
