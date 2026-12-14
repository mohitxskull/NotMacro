//! Generational GPU handles and their stable numeric forms.

use slotmap::{new_key_type, Key};

new_key_type! {
    /// Opaque, generational handle to an RGBA8 2D texture.
    pub struct Texture2D;
    /// Opaque, generational handle to a linked GLSL program.
    pub struct Shader;
    /// Opaque, generational handle to an off-screen colour target.
    pub struct RenderTarget;
}

/// Gives each generational handle the same stable numeric form.
macro_rules! handle_key {
    ($($handle:ty),* $(,)?) => {
        $(
            impl $handle {
                /// Stable numeric form of this handle, useful as a sort or
                /// grouping key.
                pub fn as_u64(self) -> u64 {
                    self.data().as_ffi()
                }
            }
        )*
    };
}

handle_key!(Texture2D, Shader, RenderTarget);
