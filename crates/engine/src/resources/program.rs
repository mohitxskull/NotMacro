//! Standalone GLSL compile-and-link helper.

use glow::HasContext;

use crate::error::EngineError;

/// Compile a vertex + fragment shader and link them into a GLSL program.
///
/// This is the low-level helper used by [`Resources::create_program`]. The
/// returned raw program is *not* tracked by any arena; callers that want
/// generational lifetime management should use the `Resources` method.
///
/// On failure the driver's info log is returned as the `Err` string.
///
/// [`Resources::create_program`]: super::Resources::create_program
pub(crate) fn create_program(
    gl: &glow::Context,
    vertex_src: &str,
    fragment_src: &str,
) -> Result<glow::Program, EngineError> {
    // SAFETY: callers reach this through `Resources` (which is `!Send + !Sync`)
    // on the GL thread with its context current. The sources are valid Rust
    // strings, and every GL object created here is deleted on each error path
    // and handed to `Resources` for deletion on success.
    unsafe {
        let vertex = gl.create_shader(glow::VERTEX_SHADER)?;
        gl.shader_source(vertex, vertex_src);
        gl.compile_shader(vertex);
        if !gl.get_shader_compile_status(vertex) {
            let log = gl.get_shader_info_log(vertex);
            gl.delete_shader(vertex);
            return Err(EngineError::message(format!(
                "vertex shader compilation failed: {log}"
            )));
        }

        let fragment = match gl.create_shader(glow::FRAGMENT_SHADER) {
            Ok(fragment) => fragment,
            Err(error) => {
                // Do not leak the already-compiled vertex shader.
                gl.delete_shader(vertex);
                return Err(error.into());
            }
        };
        gl.shader_source(fragment, fragment_src);
        gl.compile_shader(fragment);
        if !gl.get_shader_compile_status(fragment) {
            let log = gl.get_shader_info_log(fragment);
            gl.delete_shader(vertex);
            gl.delete_shader(fragment);
            return Err(EngineError::message(format!(
                "fragment shader compilation failed: {log}"
            )));
        }

        let program = match gl.create_program() {
            Ok(program) => program,
            Err(error) => {
                gl.delete_shader(vertex);
                gl.delete_shader(fragment);
                return Err(error.into());
            }
        };
        gl.attach_shader(program, vertex);
        gl.attach_shader(program, fragment);
        gl.link_program(program);
        let linked = gl.get_program_parameter_i32(program, glow::LINK_STATUS) != 0;
        let log = gl.get_program_info_log(program);

        // Shaders are reference-counted by the linked program; detaching here
        // keeps no stray objects alive once the program is eventually deleted.
        gl.delete_shader(vertex);
        gl.delete_shader(fragment);

        if !linked {
            gl.delete_program(program);
            return Err(EngineError::message(format!("program link failed: {log}")));
        }

        Ok(program)
    }
}
