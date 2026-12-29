use phencord_common::health::HookState;
use phencord_hook::HookError;

use super::state::{
   Flushed,
   State,
   Target,
   width_to_tell,
};

const PLUGIN: &str = "channelListCollapse";

/// A Discord that has both functions.
fn found() -> State {
   let mut state = State::new();
   state.found();
   state
}

/// The same with both hooks, and with a plugin that has asked for them.
fn attached() -> State {
   let mut state = found();
   assert!(state.set(PLUGIN, false));
   state.flush(|_| Ok(()));
   state
}

/// What a flush tried to hook, with `answer` as the result of every try.
fn flush(
   state: &mut State,
   mut answer: impl FnMut(Target) -> Result<(), HookError>,
) -> (Vec<Target>, Flushed) {
   let mut tried = Vec::new();
   let flushed = state.flush(|target| {
      tried.push(target);
      answer(target)
   });
   (tried, flushed)
}

#[test]
fn only_who_saves_the_width_hears_the_real_one_while_the_list_is_hidden() {
   let tell = |is_hidden, is_saving| width_to_tell(is_hidden, is_saving, || 73.0, || 312.5);
   assert_eq!(tell(false, false), 312.5);
   assert_eq!(tell(false, true), 312.5);
   assert_eq!(tell(true, false), 73.0);
   assert_eq!(tell(true, true), 312.5);
}

#[test]
fn nothing_is_hooked_until_a_plugin_asks() {
   let mut state = found();
   for _ in 0..2 {
      assert!(!state.has_work());
      let (tried, flushed) = flush(&mut state, |_| Ok(()));
      assert_eq!((tried, flushed), (vec![], Flushed::default()));
      // Every plugin that is switched off comes by here.
      state.forget("somebodyElse");
   }
}

#[test]
fn a_plugin_hears_no_where_discord_has_no_such_functions() {
   let mut state = State::new();
   assert!(!state.set(PLUGIN, true));
   assert!(!state.is_hidden() && !state.has_work());
   assert_eq!(flush(&mut state, |_| Ok(())).0, []);
}

#[test]
fn a_plugin_that_is_switched_on_gets_the_hooks_and_end_drag_comes_first() {
   let mut state = found();
   assert!(state.set(PLUGIN, false));
   assert!(state.has_work() && !state.is_hidden());
   let (tried, flushed) = flush(&mut state, |_| Ok(()));
   assert_eq!(tried, [Target::EndDrag, Target::Width]);
   assert_eq!(
      flushed.news.map(|(hooks, _)| hooks),
      Some(HookState::Active)
   );
   assert!(!state.is_hidden() && !state.has_work());

   // They are attached once.
   assert!(state.set(PLUGIN, true));
   assert!(state.is_hidden() && state.has_work());
   let (tried, flushed) = flush(&mut state, |_| Ok(()));
   assert_eq!(tried, []);
   assert_eq!(flushed, Flushed {
      redraw: true,
      news:   None,
   });
   assert!(state.set(PLUGIN, true));
   assert!(!state.has_work());
}

#[test]
fn a_busy_function_gets_its_hook_later_and_the_other_one_stays() {
   let mut state = found();
   assert!(state.set(PLUGIN, false));
   let busy = |_| Err(HookError::Busy { addr: 1 });
   let (tried, flushed) = flush(&mut state, busy);
   assert_eq!(
      (tried, flushed),
      (vec![Target::EndDrag], Flushed::default())
   );

   let (tried, flushed) = flush(&mut state, |target| {
      match target {
         Target::EndDrag => Ok(()),
         Target::Width => busy(target),
      }
   });
   assert_eq!(tried, [Target::EndDrag, Target::Width]);
   assert_eq!(flushed, Flushed::default());

   // Somebody clicks before the hook is there and hears no. The first frame
   // after the hook came lets the plugin ask again.
   assert!(!state.set(PLUGIN, true) && !state.is_hidden());
   assert_eq!(
      flush(&mut state, busy),
      (vec![Target::Width], Flushed::default())
   );
   let (tried, flushed) = flush(&mut state, |_| Ok(()));
   assert_eq!(tried, [Target::Width]);
   assert_eq!(
      flushed.news.map(|(hooks, _)| hooks),
      Some(HookState::Active)
   );
   assert!(flushed.redraw && !state.is_hidden() && !state.has_work());
   assert!(state.set(PLUGIN, true) && state.is_hidden());
}

#[test]
fn a_hook_that_fails_for_good_is_not_tried_again_and_the_plugin_hears_no() {
   for failing in [Target::EndDrag, Target::Width] {
      let mut state = found();
      assert!(state.set(PLUGIN, false) && !state.set(PLUGIN, true));
      let (_, flushed) = flush(&mut state, |target| {
         if target == failing {
            Err(HookError::TrampolineAlloc)
         } else {
            Ok(())
         }
      });
      let (hooks, detail) = flushed.news.expect("a reason");
      assert_eq!(hooks, HookState::Failed);
      let name = match failing {
         Target::EndDrag => "end_drag",
         Target::Width => "width",
      };
      assert!(detail.contains(name), "{detail}");
      assert!(!state.is_hidden() && !state.has_work());
      assert!(!state.set(PLUGIN, true));
      assert_eq!(flush(&mut state, |_| Ok(())), (vec![], Flushed::default()));
   }
}

#[test]
fn the_list_comes_back_when_the_last_plugin_lets_go() {
   let mut state = attached();
   for plugin in [PLUGIN, "another"] {
      assert!(state.set(plugin, true));
   }
   assert!(state.flush(|_| Ok(())).redraw);

   state.forget(PLUGIN);
   assert!(state.is_hidden() && !state.has_work());
   state.forget("another");
   assert!(!state.is_hidden());
   assert!(state.flush(|_| Ok(())).redraw);
}

#[test]
fn a_plugin_that_is_off_again_before_the_hooks_came_gets_none() {
   let mut state = found();
   assert!(state.set(PLUGIN, false) && state.set("another", false));
   state.forget(PLUGIN);
   assert!(state.has_work());
   state.forget("another");
   assert!(!state.has_work());
   assert_eq!(flush(&mut state, |_| Ok(())).0, []);

   assert!(state.set(PLUGIN, false));
   assert_eq!(flush(&mut state, |_| Ok(())).0, [
      Target::EndDrag,
      Target::Width
   ]);
}
