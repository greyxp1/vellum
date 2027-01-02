use std::path::PathBuf;

use color::DynamicColor;

use crate::tool::Shadow;

pub(crate) const MAX_COMMAND_SIZE: usize = 8192;

#[derive(clap::Parser)]
#[command(version, about, long_about = None)]
#[command(args_conflicts_with_subcommands = true)]
pub(super) struct Cli {
    #[command(subcommand)]
    pub(super) command: Option<Command>,

    /// Use this config file
    #[arg(long, conflicts_with = "no_config")]
    pub(super) config: Option<PathBuf>,

    /// Ignore config files
    #[arg(long)]
    pub(super) no_config: bool,
}

#[derive(Clone, PartialEq, clap::Subcommand)]
pub(crate) enum Command {
    /// Show drawing status
    Status {
        /// Show one field. Unsupported properties return null.
        #[arg(value_enum)]
        field: Option<StatusField>,
        /// Show settings for a tool
        #[arg(
            long = "target",
            value_parser = tool_name,
            hide_possible_values = true,
            next_line_help = true,
            long_help = TOOL_HELP
        )]
        tool: Option<String>,
        /// Output JSON
        #[arg(long)]
        json: bool,
        /// Test a boolean field silently: 0=true, 1=false or Vellum not running, 2=error
        #[arg(long, requires = "field", conflicts_with = "json")]
        check: bool,
    },
    /// Select a tool
    Use {
        #[arg(
            value_parser = tool_name,
            hide_possible_values = true,
            next_line_help = true,
            long_help = TOOL_HELP
        )]
        tool: String,
    },
    /// Change tool settings
    Set {
        #[arg(
            long = "target",
            value_parser = tool_name,
            global = true,
            hide_possible_values = true,
            next_line_help = true,
            long_help = TOOL_HELP
        )]
        tool: Option<String>,
        #[command(subcommand)]
        setting: ToolSetting,
    },
    /// Toggle drawing mode
    Toggle,
    /// Activate drawing mode
    Activate,
    /// Deactivate drawing mode
    Deactivate,
    /// Clear annotations
    Clear {
        /// Deactivate after clearing
        #[arg(long)]
        deactivate: bool,
    },
    /// Annotate a PNG, JPEG or WebP image
    ///
    /// Leaving drawing mode saves a PNG copy with an -edited suffix beside the original. Nothing is
    /// saved without annotations, so clear them to discard the edit.
    Edit {
        /// Image path, or - to read from stdin and write to stdout
        #[arg(value_parser = image_path, value_hint = clap::ValueHint::FilePath)]
        image: String,
        /// Write the result to stdout instead, or the original without annotations
        #[arg(long, default_value_if("image", "-", "true"))]
        stdout: bool,
    },
    /// Manage the whiteboard
    #[command(subcommand, mut_subcommands(visibility_help([
        "Enter whiteboard mode",
        "Return to desktop mode",
        "Switch between desktop and whiteboard modes",
    ])))]
    Whiteboard(WhiteboardCommand),
    /// Manage presentation mode
    #[command(subcommand, mut_subcommands(visibility_help([
        "Enable temporary marks",
        "Disable temporary marks",
        "Toggle temporary marks",
    ])))]
    Presentation(Visibility),
    /// Manage desktop annotations
    #[command(subcommand, mut_subcommands(visibility_help([
        "Show desktop annotations when inactive",
        "Hide desktop annotations when inactive",
        "Toggle desktop annotations when inactive",
    ])))]
    Annotations(Visibility),
    /// Stop Vellum
    Exit,
}

/// Describes the shared show, hide and toggle operations for one command family.
fn visibility_help(
    [show, hide, toggle]: [&'static str; 3],
) -> impl FnMut(clap::Command) -> clap::Command {
    move |command| match command.get_name() {
        "show" => command.about(show),
        "hide" => command.about(hide),
        "toggle" => command.about(toggle),
        _ => command,
    }
}

// The overlay resolves paths from its own working directory.
fn image_path(value: &str) -> Result<String, String> {
    if value == "-" {
        return Ok(value.into());
    }
    std::path::absolute(value)
        .map_err(|error| error.to_string())?
        .into_os_string()
        .into_string()
        .map_err(|_| "the path must be valid UTF-8".into())
}

const TOOL_HELP: &str = "Tool name, such as pen or a name from [tools.<name>]";

pub(crate) fn tool_name(value: &str) -> Result<String, String> {
    // Leave room for a request's fields and the settings returned with the name.
    const MAX_TOOL_NAME_SIZE: usize = MAX_COMMAND_SIZE / 2;
    if value.len() > MAX_TOOL_NAME_SIZE {
        return Err(format!(
            "tool names must be at most {MAX_TOOL_NAME_SIZE} bytes"
        ));
    }
    if value.is_empty()
        || !value
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-')
    {
        return Err("use lowercase ASCII letters, digits, underscores or hyphens".into());
    }
    Ok(value.into())
}

#[derive(Clone, Copy, PartialEq, clap::Subcommand)]
pub(crate) enum ToolSetting {
    /// Size in logical pixels
    Size {
        #[arg(value_parser = positive_size)]
        value: f32,
    },
    /// Opacity (0.05 to 1)
    Opacity {
        #[arg(value_parser = opacity)]
        value: f32,
    },
    /// Roundness (0 to 1)
    Roundness {
        #[arg(value_parser = roundness)]
        value: f32,
    },
    /// Shape fill or text background
    Filled {
        #[arg(action = clap::ArgAction::Set)]
        value: bool,
    },
    /// Annotation shadow
    Shadow {
        #[arg(value_enum)]
        value: Shadow,
    },
    /// Drawing color, shared by default. Translucent colors also set opacity where supported
    Color {
        #[arg(value_parser = visible_color)]
        value: DynamicColor,
    },
}

fn number_in_range(value: &str, min: f32, max: f32) -> Result<f32, String> {
    let number: f32 = value.parse().map_err(|_| "expected a number")?;
    if !number.is_finite() || !(min..=max).contains(&number) {
        return Err(format!("value must be between {min} and {max}"));
    }
    Ok(number)
}

pub(crate) fn positive_size(value: &str) -> Result<f32, String> {
    let number: f32 = value.parse().map_err(|_| "expected a size")?;
    if !number.is_finite() || number <= 0.0 {
        return Err("size must be finite and positive".into());
    }
    Ok(number)
}

pub(crate) fn opacity(value: &str) -> Result<f32, String> {
    number_in_range(value, MIN_OPACITY, 1.0)
}

pub(crate) fn roundness(value: &str) -> Result<f32, String> {
    number_in_range(value, 0.0, 1.0)
}

#[derive(Clone, Copy, PartialEq, clap::ValueEnum)]
pub(crate) enum StatusField {
    /// Drawing is active
    Active,
    /// Drawing mode
    Mode,
    /// Whiteboard is active
    Whiteboard,
    /// Presentation mode is active
    Presentation,
    /// Tool name
    Tool,
    /// Drawing color (sRGB)
    Color,
    /// Size in logical pixels
    Size,
    /// Opacity (0.05 to 1)
    Opacity,
    /// Roundness (0 to 1)
    Roundness,
    /// Shape fill or text background
    Filled,
    /// Annotation shadow
    Shadow,
    /// Editing a text annotation
    TextEditing,
    /// Keep annotations visible when inactive
    AnnotationsVisible,
    /// Whiteboard background color (sRGB)
    WhiteboardBackground,
}

#[derive(Clone, Copy, PartialEq, clap::Subcommand)]
pub(crate) enum Visibility {
    Show,
    Hide,
    Toggle,
}

#[derive(Clone, PartialEq, clap::Subcommand)]
pub(crate) enum WhiteboardCommand {
    #[command(flatten)]
    Visibility(Visibility),
    /// Clear the board's annotations
    Clear,
    /// Set the board's background color
    Background {
        /// Opaque CSS color, such as `white`, `#EBEBEB`, or `oklab(0.5 0.2 0)`
        #[arg(value_parser = opaque_color)]
        color: DynamicColor,
    },
}

pub(crate) fn opaque_color(value: &str) -> Result<DynamicColor, String> {
    let color: DynamicColor = value
        .parse()
        .map_err(|error| format!("invalid color: {error}"))?;
    if color.components[3] != 1.0 {
        return Err("whiteboard color must be opaque".into());
    }
    Ok(color)
}

pub(crate) const MIN_OPACITY: f32 = 0.05;

pub(crate) fn visible_color(value: &str) -> Result<DynamicColor, String> {
    let color: DynamicColor = value
        .parse()
        .map_err(|error| format!("invalid color: {error}"))?;
    if !color
        .convert(color::ColorSpaceTag::Srgb)
        .clip()
        .components
        .iter()
        .all(|value| value.is_finite())
    {
        return Err("color components must be finite".into());
    }
    if color.components[3] < MIN_OPACITY {
        return Err(format!("color opacity must be at least {MIN_OPACITY}"));
    }
    Ok(color)
}
