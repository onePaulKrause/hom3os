//! The app's five themes, kept byte for byte as the HOM3OS kernel has them (its src/ui.rs,
//! THEMES), which took them from the app's own CSS. tools/audit.py checks the copy when it is
//! given the kernel's tree.

#[derive(Clone, Copy)]
pub struct Theme {
    pub name: &'static str,
    pub bg: u32,
    pub panel: u32,
    pub text: u32,
    pub dim: u32,
    pub accent: u32,
    pub warn: u32,
}

pub static THEMES: [Theme; 5] = [
    Theme { name: "Cyber", bg: 0x000B_0E0C, panel: 0x0012_1714, text: 0x00D7_E6DD, dim: 0x006F_8479, accent: 0x005C_FFB3, warn: 0x00FF_5C7A },
    Theme { name: "Corporate", bg: 0x00F3_F7FB, panel: 0x00FF_FFFF, text: 0x0016_324F, dim: 0x005A_7392, accent: 0x001F_6FD6, warn: 0x00C5_3049 },
    Theme { name: "Nautical", bg: 0x0007_1523, panel: 0x000C_2236, text: 0x00DC_EBF5, dim: 0x007F_9DB3, accent: 0x00D9_A441, warn: 0x00FF_6B6B },
    Theme { name: "Gamer", bg: 0x0007_030A, panel: 0x0012_0609, text: 0x00F2_E9EC, dim: 0x00B3_919C, accent: 0x00FF_2B4A, warn: 0x00FF_B020 },
    Theme { name: "Celestial", bg: 0x0005_0D1F, panel: 0x000C_1A34, text: 0x00E8_F0FA, dim: 0x008A_A3C0, accent: 0x00F5_C542, warn: 0x00FF_B020 },
];
