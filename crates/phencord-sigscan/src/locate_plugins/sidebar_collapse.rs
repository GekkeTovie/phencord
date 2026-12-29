//! Locates the outer channel sidebar layout hooks of Discord Phoenix on
//! Windows x86_64.
//!
//! The host does not hardcode build addresses. It anchors `Workspace::render`
//! by the `core::panic::Location` slots of `sidebar_resize.rs` and
//! `docked_editors.rs`, finds the sidebar handle gate and the inlined
//! `SidebarResize::width` call inside that function, and walks the call graph
//! through the transient `crate::index` to find the width, column, publish and
//! rail functions. Every address is checked against the function table and
//! must have room for the 32-byte hook probe. Missing or ambiguous sites make
//! collapse unavailable so the plugin falls back to hiding only the channel
//! list.

use std::collections::{
   BTreeSet,
   HashSet,
};

use serde::{
   Deserialize,
   Serialize,
};

use super::{
   channel_list::unique,
   composer_decode::{
      Func,
      size,
   },
   find_location_slots_by_suffix,
   wave3b_part2::owner_funcs_all,
};
use crate::{
   func_decode::func_calls,
   image::{
      Arch,
      BinaryFormat,
      BinaryImage,
   },
};

/// RVAs of the sidebar collapse hook sites, relative to the image base.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidebarCollapseSigs {
   /// `SidebarResize::width` function prologue.
   pub width_rva:       u64,
   /// Sidebar column layout function prologue.
   pub column_rva:      u64,
   /// Sidebar width publish function prologue.
   pub publish_rva:     u64,
   /// Server rail width function prologue.
   pub rail_rva:        u64,
   /// Inlined `SidebarResize::width` call in `Workspace::render`.
   pub render_call_rva: u64,
   /// Immediate byte of the `cmp` that gates the sidebar width.
   pub gate_rva:        u64,
}

const SIDEBAR_RESIZE_RS: &[u8] = b"sidebar_resize.rs";
const DOCKED_EDITORS_RS: &[u8] = b"docked_editors.rs";
/// `nop; movq xmm0, [rbp+0x1C10]` that follows the inlined width call.
const RENDER_CALL_TAIL: &[u8] = &[0x90, 0x66, 0x0F, 0x7E, 0x85, 0x10, 0x1C, 0x00, 0x00];
/// `cmp byte [rbp+0x22CA], 0; je +0x10`; the immediate is the 7th byte.
const GATE_CMP: &[u8] = &[0x80, 0xBD, 0xCA, 0x22, 0x00, 0x00, 0x00, 0x74, 0x10];
/// `subss` and `addss` in the sidebar column width math.
const COLUMN_SUBSS: &[u8] = &[0xF3, 0x0F, 0x5C];
const COLUMN_ADDSS: &[u8] = &[0xF3, 0x0F, 0x58];

/// `Workspace::render` is much larger than its small layout callees.
const MIN_RENDER_SIZE: u64 = 0x400;
/// The column and publish callers are small; larger callers share the target
/// by accident or live in unrelated workspace code.
const MAX_SMALL_CALLER_SIZE: u64 = 0x80;
/// `InlineHook::attach_with_slot` copies this many bytes from the target.
const PROBE_ROOM: usize = 0x20;

fn function_start(img: &BinaryImage<'_>, va: u64) -> Option<Func> {
   let f = img.find_function(va)?;
   (f.start == va).then_some((f.start, f.end))
}

fn owner_function(img: &BinaryImage<'_>, va: u64) -> Option<Func> {
   let f = img.find_function(va)?;
   Some((f.start, f.end))
}

fn has_probe_room(img: &BinaryImage<'_>, f: Func) -> bool {
   size(f) >= PROBE_ROOM as u64 && img.text.slice_at(f.0, PROBE_ROOM).is_some()
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
   !needle.is_empty()
      && haystack
         .windows(needle.len())
         .any(|window| window == needle)
}

fn unique_offset(bytes: &[u8], needle: &[u8], name: &str) -> Result<usize, String> {
   let mut hit = None;
   let mut count = 0usize;
   for (offset, window) in bytes.windows(needle.len()).enumerate() {
      if window == needle {
         count += 1;
         hit = Some(offset);
      }
   }
   match count {
      1 => Ok(hit.expect("one match")),
      0 => Err(format!("sidebar_collapse: {name} signature not found")),
      n => {
         Err(format!(
            "sidebar_collapse: {name} signature matched {n} places"
         ))
      },
   }
}

fn locate_render(img: &BinaryImage<'_>) -> Result<Func, String> {
   let resize_slots = find_location_slots_by_suffix(img, SIDEBAR_RESIZE_RS);
   let docked_slots = find_location_slots_by_suffix(img, DOCKED_EDITORS_RS);
   if resize_slots.is_empty() || docked_slots.is_empty() {
      return Err("sidebar_collapse: render anchors not found".to_owned());
   }
   let mut targets = resize_slots.clone();
   targets.extend(&docked_slots);
   let refs = crate::index::code_refs(img, &targets);
   let owners: BTreeSet<Func> = owner_funcs_all(img, &refs, &[&resize_slots, &docked_slots])
      .into_iter()
      .filter(|&f| size(f) >= MIN_RENDER_SIZE)
      .collect();
   unique(owners)
      .ok_or_else(|| "sidebar_collapse: render function not found or ambiguous".to_owned())
}

/// Returns the call site VA and function start a `call rel32` at the tail's
/// preceding five bytes targets.
fn render_call_target(
   img: &BinaryImage<'_>,
   render: Func,
   bytes: &[u8],
   offset: usize,
) -> Result<(u64, Func), String> {
   if offset < 5 || bytes[offset - 5] != 0xE8 {
      return Err("sidebar_collapse: render call opcode not found".to_owned());
   }
   let call_off = offset - 5;
   let call_va = render.0 + call_off as u64;
   let disp = i32::from_le_bytes(
      bytes[call_off + 1..call_off + 5]
         .try_into()
         .expect("four displacement bytes"),
   ) as i64;
   let target = call_va.wrapping_add(5).wrapping_add_signed(disp);
   let width = function_start(img, target)
      .ok_or_else(|| "sidebar_collapse: render call target is not a function start".to_owned())?;
   Ok((call_va, width))
}

/// Locates every sidebar collapse hook site in `img`.
pub fn locate_sidebar_collapse(img: &BinaryImage<'_>) -> Result<SidebarCollapseSigs, String> {
   if img.format != BinaryFormat::Pe || img.arch != Arch::X64 {
      return Err("sidebar_collapse: only available on Windows x86_64".to_owned());
   }
   let render = locate_render(img)?;
   let bytes = img
      .text
      .slice_at(render.0, size(render) as usize)
      .ok_or_else(|| "sidebar_collapse: render bytes unavailable".to_owned())?;

   let gate_off = unique_offset(bytes, GATE_CMP, "gate")?;
   let gate_va = render.0 + gate_off as u64 + 6;

   let tail_off = unique_offset(bytes, RENDER_CALL_TAIL, "render call tail")?;
   let (call_va, width) = render_call_target(img, render, bytes, tail_off)?;
   if !has_probe_room(img, width) {
      return Err("sidebar_collapse: width function too small to hook".to_owned());
   }

   let mut targets = HashSet::new();
   targets.insert(width.0);
   let mut small_callers = BTreeSet::new();
   for (site, _) in crate::index::find_callers(img, &targets) {
      if site >= render.0 && site < render.1 {
         continue;
      }
      let Some(owner) = owner_function(img, site) else {
         continue;
      };
      if owner == render || size(owner) > MAX_SMALL_CALLER_SIZE {
         continue;
      }
      small_callers.insert(owner);
   }
   if small_callers.len() != 2 {
      return Err(format!(
         "sidebar_collapse: expected column and publish callers, found {}",
         small_callers.len()
      ));
   }
   let mut callers = small_callers.into_iter();
   let first = callers.next().expect("two callers");
   let second = callers.next().expect("two callers");
   let is_column = |f: Func| -> bool {
      img.text
         .slice_at(f.0, size(f) as usize)
         .is_some_and(|code| {
            contains_bytes(code, COLUMN_SUBSS) && contains_bytes(code, COLUMN_ADDSS)
         })
   };
   let (column, publish) = match (is_column(first), is_column(second)) {
      (true, false) => (first, second),
      (false, true) => (second, first),
      (true, true) => {
         return Err("sidebar_collapse: ambiguous column caller".to_owned());
      },
      (false, false) => {
         return Err("sidebar_collapse: column caller with float layout math not found".to_owned());
      },
   };
   if !has_probe_room(img, column) {
      return Err("sidebar_collapse: column function too small to hook".to_owned());
   }
   if !has_probe_room(img, publish) {
      return Err("sidebar_collapse: publish function too small to hook".to_owned());
   }

   let mut saw_width = false;
   let mut rail_callees = BTreeSet::new();
   for (_, target) in func_calls(img, column.0, column.1) {
      if target == width.0 {
         saw_width = true;
      } else if let Some(callee) = function_start(img, target) {
         rail_callees.insert(callee);
      }
   }
   if !saw_width {
      return Err("sidebar_collapse: column does not call the width function".to_owned());
   }
   let rail = unique(rail_callees)
      .ok_or_else(|| "sidebar_collapse: rail width callee not found or ambiguous".to_owned())?;
   if !has_probe_room(img, rail) {
      return Err("sidebar_collapse: rail function too small".to_owned());
   }

   Ok(SidebarCollapseSigs {
      width_rva:       img.va_to_rva(width.0),
      column_rva:      img.va_to_rva(column.0),
      publish_rva:     img.va_to_rva(publish.0),
      rail_rva:        img.va_to_rva(rail.0),
      render_call_rva: img.va_to_rva(call_va),
      gate_rva:        img.va_to_rva(gate_va),
   })
}
