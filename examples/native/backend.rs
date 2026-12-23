//! Native backend names shared by static applications and the plugin loader.
/// Known build-selected platform identities; an optional runtime request verifies the deployed one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Backend {
    /// GLES3 provider and its GLSL compiler.
    Glow,
    /// Vulkan provider and its SPIR-V compiler.
    Vulkan,
    /// WGPU provider and its WGSL compiler.
    Wgpu,
}
impl Backend {
    /// Every recognized native platform descriptor.
    pub const ALL: [Self; 3] = [Self::Glow, Self::Vulkan, Self::Wgpu];
    /// Exact public CLI value, also used by the platform build command.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Glow => "glow",
            Self::Vulkan => "vulkan",
            Self::Wgpu => "wgpu",
        }
    }
    /// Parse user configuration without registering plugins or touching a native subsystem.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|backend| backend.name() == name)
    }
}
