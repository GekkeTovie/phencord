//! Locates the outer channel sidebar layout hooks of Discord Phoenix on
//! Windows x86_64.
//!
//! The host does not hardcode build addresses: it searches the live text
//! section for the instruction signatures of the sidebar width, column,
//! publish and rail functions, the inlined render call site and the sidebar
//! handle gate. Each signature must match exactly once, otherwise collapse
//! stays unavailable and the plugin falls back to hiding only the channel
//! list.

use serde::{
   Deserialize,
   Serialize,
};

use crate::image::{
   Arch,
   BinaryFormat,
   BinaryImage,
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

const WIDTH_PROLOGUE: &[u8] = &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x48, 0x48, 0x8D, 0x42, 0x28];
const COLUMN_PROLOGUE: &[u8] = &[0x48, 0x83, 0xEC, 0x38, 0x0F, 0x29, 0x74, 0x24, 0x20, 0xE8];
const PUBLISH_PROLOGUE: &[u8] = &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x30, 0x4C, 0x89, 0xC6];
const RAIL_PROLOGUE: &[u8] = &[0x48, 0x83, 0xEC, 0x28, 0x48, 0x8D, 0x0D];
/// `nop; movq xmm0, [rbp+0x1C10]` that follows the inlined width call.
const RENDER_CALL_TAIL: &[u8] = &[0x90, 0x66, 0x0F, 0x7E, 0x85, 0x10, 0x1C, 0x00, 0x00];
/// `cmp byte [rbp+0x22CA], 0; je +0x10`; the immediate is the 7th byte.
const GATE_CMP: &[u8] = &[0x80, 0xBD, 0xCA, 0x22, 0x00, 0x00, 0x00, 0x74, 0x10];

fn find_unique(img: &BinaryImage<'_>, name: &str, needle: &[u8]) -> Result<u64, String> {
   let bytes = img.text.bytes;
   let mut hit = None;
   let mut count = 0usize;
   for (offset, window) in bytes.windows(needle.len()).enumerate() {
      if window == needle {
         count += 1;
         hit = Some(img.va_to_rva(img.text.va + offset as u64));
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

/// Finds the render call site from its fixed tail and validates the preceding
/// `call rel32` opcode.
fn find_render_call(img: &BinaryImage<'_>) -> Result<u64, String> {
   let bytes = img.text.bytes;
   let mut hit = None;
   let mut count = 0usize;
   for (offset, window) in bytes.windows(RENDER_CALL_TAIL.len()).enumerate() {
      if window == RENDER_CALL_TAIL && offset > 0 && bytes[offset - 1] == 0xE8 {
         count += 1;
         hit = Some(img.va_to_rva(img.text.va + (offset - 1) as u64));
      }
   }
   match count {
      1 => Ok(hit.expect("one match")),
      0 => Err("sidebar_collapse: render call signature not found".to_owned()),
      n => {
         Err(format!(
            "sidebar_collapse: render call signature matched {n} places"
         ))
      },
   }
}

/// Locates every sidebar collapse hook site in `img`.
pub fn locate_sidebar_collapse(img: &BinaryImage<'_>) -> Result<SidebarCollapseSigs, String> {
   if img.format != BinaryFormat::Pe || img.arch != Arch::X64 {
      return Err("sidebar_collapse: only available on Windows x86_64".to_owned());
   }
   let width_rva = find_unique(img, "width", WIDTH_PROLOGUE)?;
   let column_rva = find_unique(img, "column", COLUMN_PROLOGUE)?;
   let publish_rva = find_unique(img, "publish", PUBLISH_PROLOGUE)?;
   let rail_rva = find_unique(img, "rail", RAIL_PROLOGUE)?;
   let render_call_rva = find_render_call(img)?;
   let gate_cmp_rva = find_unique(img, "gate", GATE_CMP)?;
   Ok(SidebarCollapseSigs {
      width_rva,
      column_rva,
      publish_rva,
      rail_rva,
      render_call_rva,
      gate_rva: gate_cmp_rva + 6,
   })
}
