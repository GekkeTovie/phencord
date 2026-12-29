//! Which plugins want the channel list hidden, and how far the hooks are.

use std::collections::BTreeMap;

use phencord_common::health::HookState;
use phencord_hook::HookError;

/// What the hook on `width` answers. Whoever saves the width hears the real
/// one, or the list would stay narrow without the plugin.
pub(super) fn width_to_tell(
   is_hidden: bool,
   is_saving: bool,
   without_list: impl FnOnce() -> f32,
   real: impl FnOnce() -> f32,
) -> f32 {
   if is_hidden && !is_saving {
      without_list()
   } else {
      real()
   }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
   EndDrag,
   Width,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hooks {
   /// Nobody has found the functions in this Discord.
   Nowhere,
   /// No plugin has asked yet.
   Unused,
   /// The next [`State::flush`] attaches them.
   Wanted,
   Attached,
   /// They cannot be attached, and trying again does not help.
   Failed,
}

#[derive(Debug)]
pub(super) struct State {
   hooks:        Hooks,
   /// `end_drag` is hooked already, `width` is not.
   has_end_drag: bool,
   /// The plugins that have asked, and whether they want the list hidden.
   plugins:      BTreeMap<String, bool>,
   /// The list came or went and the window does not show it yet.
   has_changed:  bool,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Flushed {
   pub(super) redraw: bool,
   /// Set when the hooks are there, and when they never will be.
   pub(super) news:   Option<(HookState, String)>,
}

impl State {
   pub(super) const fn new() -> Self {
      Self {
         hooks:        Hooks::Nowhere,
         has_end_drag: false,
         plugins:      BTreeMap::new(),
         has_changed:  false,
      }
   }

   /// This Discord has both functions.
   pub(super) fn found(&mut self) {
      if self.hooks == Hooks::Nowhere {
         self.hooks = Hooks::Unused;
      }
   }

   pub(super) fn is_hidden(&self) -> bool {
      self.plugins.values().any(|hidden| *hidden)
   }

   pub(super) fn has_work(&self) -> bool {
      self.hooks == Hooks::Wanted || self.has_changed
   }

   /// Returns `false` when the list cannot be hidden here.
   pub(super) fn set(&mut self, plugin: &str, hidden: bool) -> bool {
      if matches!(self.hooks, Hooks::Nowhere | Hooks::Failed) {
         return false;
      }
      self.change(|plugins| {
         plugins.insert(plugin.to_owned(), hidden);
      });
      if self.hooks == Hooks::Unused {
         self.hooks = Hooks::Wanted;
      }
      true
   }

   /// The plugin is off now.
   pub(super) fn forget(&mut self, plugin: &str) {
      self.change(|plugins| {
         plugins.remove(plugin);
      });
      if self.plugins.is_empty() && self.hooks == Hooks::Wanted {
         self.hooks = Hooks::Unused;
      }
   }

   fn change(&mut self, change: impl FnOnce(&mut BTreeMap<String, bool>)) {
      let was_hidden = self.is_hidden();
      change(&mut self.plugins);
      self.has_changed |= self.is_hidden() != was_hidden;
   }

   /// Attaches the hooks when somebody waits for them. A function that is busy
   /// gets its hook the next time.
   pub(super) fn flush(&mut self, attach: impl FnMut(Target) -> Result<(), HookError>) -> Flushed {
      let mut news = None;
      if self.hooks == Hooks::Wanted {
         match self.attach_all(attach) {
            Ok(()) => {
               self.hooks = Hooks::Attached;
               news = Some((HookState::Active, "hooks active".to_owned()));
            },
            Err(HookError::Busy { .. }) => return Flushed::default(),
            Err(e) => {
               let what = if self.has_end_drag {
                  "width"
               } else {
                  "end_drag"
               };
               self.hooks = Hooks::Failed;
               self.change(BTreeMap::clear);
               news = Some((HookState::Failed, format!("no hook on {what}: {e}")));
            },
         }
      }
      Flushed {
         redraw: std::mem::take(&mut self.has_changed),
         news,
      }
   }

   /// `end_drag` first, so nobody ever saves the width without the list. A hook
   /// that is there stays when the other one fails, alone it changes nothing.
   fn attach_all(
      &mut self,
      mut attach: impl FnMut(Target) -> Result<(), HookError>,
   ) -> Result<(), HookError> {
      if !self.has_end_drag {
         attach(Target::EndDrag)?;
         self.has_end_drag = true;
      }
      attach(Target::Width)
   }
}
