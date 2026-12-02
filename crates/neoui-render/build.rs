// SPDX-License-Identifier: Apache-2.0
fn main() {
    // the kit's setup: glyphs baked in at build time (no font files on the target), SDF so the window-scaled font
    // sizes render at any pixel size, and po/<lang>/neoui.po bundled (O2)
    slint_build::compile_with_config("../../ui/shell.slint", neoui_kit::config())
        .expect("compile ui/shell.slint");
}
