//! Synthetic PE x86-64 tests for the anchored sidebar collapse locator in
//! `locate_plugins::sidebar_collapse`.

#![forbid(unsafe_code)]

use super::{
   sidebar_collapse::locate_sidebar_collapse,
   test_image::{
      Op,
      Prog,
      with_image,
   },
};
use crate::image::{
   Arch,
   BinaryFormat,
};

const GATE_CMP: &[u8] = &[0x80, 0xBD, 0xCA, 0x22, 0x00, 0x00, 0x00, 0x74, 0x10];
const RENDER_TAIL: &[u8] = &[0x90, 0x66, 0x0F, 0x7E, 0x85, 0x10, 0x1C, 0x00, 0x00];
const FLOAT_MATH: &[u8] = &[0xF3, 0x0F, 0x5C, 0x00, 0xF3, 0x0F, 0x58, 0x00];

fn valid_program() -> Prog {
   vec![
      ("render", vec![
         Op::Loc("sidebar_resize.rs"),
         Op::Loc("docked_editors.rs"),
         Op::X64(GATE_CMP),
         Op::Call("width"),
         Op::X64(RENDER_TAIL),
         Op::Pad(0x400),
      ]),
      ("width", vec![Op::Pad(0x28)]),
      ("column", vec![
         Op::X64(FLOAT_MATH),
         Op::Call("width"),
         Op::Call("rail"),
         Op::Pad(0x10),
      ]),
      ("publish", vec![Op::Call("width"), Op::Pad(0x28)]),
      ("rail", vec![Op::Pad(0x28)]),
      ("big_caller", vec![Op::Call("width"), Op::Pad(0x90)]),
      ("decoy", vec![Op::Pad(0x28)]),
   ]
}

fn locate(program: &Prog) -> Result<super::sidebar_collapse::SidebarCollapseSigs, String> {
   let (result, _) = with_image((BinaryFormat::Pe, Arch::X64), program, |img| {
      let _guard = crate::index::enter(img);
      locate_sidebar_collapse(img)
   });
   result
}

#[test]
fn anchored_locator_resolves_the_sidebar_collapse_graph() {
   let program = valid_program();
   let (sigs, at) = with_image((BinaryFormat::Pe, Arch::X64), &program, |img| {
      let _guard = crate::index::enter(img);
      locate_sidebar_collapse(img).expect("valid sidebar collapse graph")
   });
   assert_eq!(sigs.width_rva, at.at("width").unwrap());
   assert_eq!(sigs.column_rva, at.at("column").unwrap());
   assert_eq!(sigs.publish_rva, at.at("publish").unwrap());
   assert_eq!(sigs.rail_rva, at.at("rail").unwrap());
   let render = at.at("render").unwrap();
   assert_eq!(sigs.render_call_rva, render + 7 + 7 + 9);
   assert_eq!(sigs.gate_rva, render + 7 + 7 + 6);
}

#[test]
fn locator_rejects_other_formats_and_architectures() {
   let program = valid_program();
   for target in [
      (BinaryFormat::MachO, Arch::Arm64),
      (BinaryFormat::Elf, Arch::X64),
   ] {
      let (result, _) = with_image(target, &program, locate_sidebar_collapse);
      assert!(
         result.is_err(),
         "{target:?} must be rejected even with the anchor strings"
      );
   }
}

#[test]
fn missing_or_duplicate_render_anchors_are_rejected() {
   let mut missing = valid_program();
   missing[0]
      .1
      .retain(|op| !matches!(op, Op::Loc("docked_editors.rs")));
   assert!(locate(&missing).is_err());

   let mut duplicate = valid_program();
   duplicate.push(("render_copy", vec![
      Op::Loc("sidebar_resize.rs"),
      Op::Loc("docked_editors.rs"),
      Op::X64(GATE_CMP),
      Op::Call("width"),
      Op::X64(RENDER_TAIL),
      Op::Pad(0x400),
   ]));
   assert!(locate(&duplicate).is_err());
}

#[test]
fn missing_or_duplicate_gate_is_rejected() {
   let mut missing = valid_program();
   missing[0].1.retain(|op| !matches!(op, Op::X64(GATE_CMP)));
   assert!(locate(&missing).is_err());

   let mut duplicate = valid_program();
   duplicate[0].1.push(Op::X64(GATE_CMP));
   assert!(locate(&duplicate).is_err());
}

#[test]
fn incidental_e8_before_the_tail_is_not_a_call_site() {
   let mut program = valid_program();
   let render = &mut program[0].1;
   let pos = render
      .iter()
      .position(|op| matches!(op, Op::Call("width")))
      .expect("width call in fixture");
   render[pos] = Op::X64(&[0x90, 0x90, 0x90, 0x90, 0xE8]);
   assert!(locate(&program).is_err());
}

#[test]
fn render_call_must_target_the_width_function() {
   let mut program = valid_program();
   let render = &mut program[0].1;
   let pos = render
      .iter()
      .position(|op| matches!(op, Op::Call("width")))
      .expect("width call in fixture");
   render[pos] = Op::Call("decoy");
   let err = locate(&program).expect_err("decoy target must not resolve the graph");
   assert!(err.contains("callers"), "{err}");
}

#[test]
fn hooked_functions_need_a_32_byte_probe_window() {
   let mut program = valid_program();
   program
      .iter_mut()
      .find(|(name, _)| *name == "width")
      .expect("width fixture")
      .1 = vec![Op::Pad(0x04)];
   let err = locate(&program).expect_err("small width must be rejected");
   assert!(err.contains("too small"), "{err}");
}

#[test]
fn column_must_be_distinguished_by_its_float_math_and_rail_callee() {
   let mut no_float = valid_program();
   no_float
      .iter_mut()
      .find(|(name, _)| *name == "column")
      .expect("column fixture")
      .1 = vec![
      Op::X64(&[0x90, 0x90]),
      Op::Call("width"),
      Op::Call("rail"),
      Op::Pad(0x20),
   ];
   let err = locate(&no_float).expect_err("column without float math must fail");
   assert!(err.contains("float layout math"), "{err}");

   let mut no_rail = valid_program();
   no_rail
      .iter_mut()
      .find(|(name, _)| *name == "column")
      .expect("column fixture")
      .1 = vec![Op::X64(FLOAT_MATH), Op::Call("width"), Op::Pad(0x20)];
   let err = locate(&no_rail).expect_err("column without a rail callee must fail");
   assert!(err.contains("rail"), "{err}");
}
