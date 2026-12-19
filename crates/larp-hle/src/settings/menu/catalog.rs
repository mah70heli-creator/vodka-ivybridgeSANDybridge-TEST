//! The rows in F10. The game definitions own the values and how they apply.
use std::borrow::Cow;

use larp_game::settings::Setting;
use crate::settings::definitions;

use crate::modules::gameinput::mnk;

use super::controls::Id;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tab {
    Graphics,
    Display,
    Controls,
    KeyBindings,
    Advanced,
}

impl Tab {
    pub(super) const ALL: [Tab; 5] = [Self::Graphics, Self::Display, Self::Controls, Self::KeyBindings, Self::Advanced];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Graphics => "Graphics",
            Self::Display => "Display",
            Self::Controls => "Controls",
            Self::KeyBindings => "Key bindings",
            Self::Advanced => "Advanced",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Item {
    Option(&'static str),
    Control(Id),
}

pub(super) struct Group {
    pub title: &'static str,
    pub note: Option<&'static str>,
    pub major: bool,
    pub items: &'static [Item],
}

const fn group(title: &'static str, items: &'static [Item]) -> Group {
    Group { title, items, note: None, major: false }
}

pub(super) fn groups(tab: Tab) -> &'static [Group] {
    match tab {
        Tab::Graphics => &[IMAGE, SMOOTHNESS, DETAIL, EFFECTS, EXPERIMENTAL],
        Tab::Display => &[SCREEN, BRIGHTNESS, CAMERA, OVERLAYS],
        Tab::Controls => CONTROLS,
        Tab::KeyBindings => BINDINGS,
        Tab::Advanced => &[RENDERING, OVERRIDES, SHADOWS, LIGHTING, WATER, TEXTURES, WORLD],
    }
}

const OVERRIDES: Group = Group {
    title: "Engine overrides",
    note: Some("Console settings that were never tested on PC. Some do nothing, and some can break the picture."),
    major: true,
    items: &[],
};

const CONTROLS: &[Group] = &[
    group("Mouse", &[
        Item::Control(Id::AimSensitivity),
        Item::Control(Id::StickSensitivity),
        Item::Control(Id::InvertY),
        Item::Control(Id::WheelWeaponSwitch),
    ]),
    group("Keyboard", &[
        Item::Control(Id::SprintMode),
        Item::Control(Id::NativeActions),
        Item::Control(Id::AutoPadLayout),
        Item::Control(Id::PromptStyle),
    ]),
    group("Driving", &[Item::Control(Id::KeyboardDriving), Item::Control(Id::VehicleAutoCenter)]),
    CONTROLLER,
];

// Resolve names at compile time so rearranging mnk::CONTROLS cannot move a binding to the wrong group.
const fn bind(key: &str) -> Item {
    let mut i = 0;
    while i < mnk::CONTROLS.len() {
        let candidate = mnk::CONTROLS[i].key.as_bytes();
        if candidate.len() == key.len() {
            let mut j = 0;
            while j < key.len() && candidate[j] == key.as_bytes()[j] {
                j += 1;
            }
            if j == key.len() {
                return Item::Control(Id::Bind(i));
            }
        }
        i += 1;
    }
    panic!("unknown binding")
}

const BINDINGS: &[Group] = &[
    group("On foot", &[
        bind("MoveUp"), bind("MoveDown"), bind("MoveLeft"), bind("MoveRight"),
        bind("A"), bind("X"), bind("LS"), bind("RS"), bind("Dive"), bind("Sprint"),
    ]),
    group("Combat", &[
        bind("RT"), bind("LT"), bind("B"), bind("LB"), bind("RB"),
        bind("QuickThrow"), bind("SwitchShoulder"), bind("Focus"),
    ]),
    group("Vehicles", &[
        bind("Y"), bind("Handbrake"), bind("Horn"), bind("Headlights"), bind("VehicleAim"),
    ]),
    group("Aircraft", &[
        bind("AircraftYawLeft"), bind("AircraftYawRight"), bind("AircraftPitchForward"),
        bind("AircraftPitchBack"), bind("AircraftGear"),
    ]),
    group("Phone and menus", &[
        bind("DpadRight"), bind("DpadUp"), bind("View"), bind("Menu"), bind("DpadDown"), bind("DpadLeft"),
    ]),
    group("Minigames", &[
        bind("RightStickMouse"), bind("LookUp"), bind("LookDown"), bind("LookLeft"), bind("LookRight"),
    ]),
    group("Defaults", &[Item::Control(Id::ResetDefaults)]),
];

pub(super) struct Words {
    pub label: &'static str,
    pub about: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind { Stepper, Switch, Slider, Fixed }

struct Entry {
    words: Words,
    kind: Kind,
    visible: fn(&dyn Fn(&str) -> f64) -> bool,
    descending: bool,
}

const fn row(label: &'static str, about: &'static str) -> Entry {
    Entry { words: Words { label, about }, kind: Kind::Stepper, visible: |_| true, descending: false }
}

impl Entry {
    const fn when(mut self, visible: fn(&dyn Fn(&str) -> f64) -> bool) -> Self {
        self.visible = visible;
        self
    }

    const fn slider(mut self) -> Self {
        self.kind = Kind::Slider;
        self
    }

    const fn reverse(mut self) -> Self {
        self.descending = true;
        self
    }
}

// Keep each key in one place, both for the ordered group and for lookup by key.
macro_rules! options {
    ($($group:ident($title:literal) { $($key:literal => $row:expr,)+ })+) => {
        $(const $group: Group = group($title, &[$(Item::Option($key)),+]);)+

        fn entry(key: &str) -> Option<Entry> {
            match key {
                $($($key => Some(const { $row }),)+)+
                _ => None,
            }
        }
    };
}

options! {
    IMAGE("Image quality") {
        "upscaler" => row("Upscaling",
            "Rebuilds a sharp image from fewer pixels. TAAU is the game's own upscaler. DLSS needs an RTX GPU."),
        "upscaler_mode" => row("Upscaling mode",
            "Lower modes render fewer pixels for more FPS. Native renders at full resolution.")
            .when(|v| v("upscaler") > 0.0),
        "upscaler_sharpening" => row("Sharpness",
            "Raise it for crisper detail. Too high adds bright halos around edges.")
            .slider().when(|v| v("upscaler") > 0.0),
        "upscaler_sharpener" => row("Sharpening filter",
            "RCAS and NIS work with DLSS and FSR. CAS needs DLSS.")
            .when(|v| v("upscaler") > 0.0 && v("upscaler_sharpening") > 0.0),
        "ray_reconstruction" => row("Ray Reconstruction",
            "Uses DLSS to clean up noise in ray-traced reflections and shadows. Uses more VRAM."),
    }
    SMOOTHNESS("Smoothness and response") {
        "frame_generation" => row("Frame generation",
            "Adds frames for smoother motion. Needs DLSS, FSR or XeSS upscaling. It adds input delay, so turn it on \
             when the game already runs at 40 FPS or more."),
        "frame_generator" => row("Frame generation type",
            "DLSS works on RTX 40 and 50. On RTX 20 and 30 it needs Unlock frame generation or DLSS INT8 in the \
             launcher. FSR and XeSS give 2x on NVIDIA and AMD GPUs. XeSS applies after a restart.")
            .when(|v| v("frame_generation") > 0.0),
        "reflex" => row("NVIDIA Reflex",
            "Makes the game react faster to your input. Boost also keeps the GPU clock high, which uses more power."),
        "frame_warp" => row("Reflex Frame Warp",
            "Experimental. Shifts each frame to your latest aim. Needs an RTX GPU and an upscaler. Works with DLSS \
             frame generation or with frame generation off."),
    }
    DETAIL("Detail") {
        "texture_detail" => row("Texture quality",
            "Lower this first if you run out of VRAM. Each step down halves the resolution of streamed textures.")
            .reverse(),
        "draw_scale" => row("Draw distance",
            "How far away objects and grass keep their detail. Below 100%, the game also hides more small objects.")
            .slider(),
        "crowd_density" => row("Pedestrian density", "Fewer pedestrians take load off the CPU in busy areas.").slider(),
        "traffic_density" => row("Traffic density",
            "Fewer moving and parked vehicles take load off the CPU in busy areas.").slider(),
    }
    EFFECTS("Effects") {
        "motion_blur" => row("Motion blur", "Blurs fast movement."),
        "depth_of_field" => row("Depth of field", "Blurs whatever is outside the camera's focus, mostly in cutscenes."),
        "vignette" => row("Vignette", "Darkens the corners of the screen."),
        "aim_vignette" => row("Aim and speed vignette", "Darkens the corners while you aim or drive fast."),
        "dark_edges" => row("Dark screen edges",
            "Darkens the borders of the picture. If the edges look blocky with this off, turn it back on."),
        "heat_haze" => row("Heat haze", "Shimmer above hot roads and engines."),
        "rain_fix" => row("Rain fix",
            "Brings back missing rain in free roam. Missions and cutscenes keep their own rain."),
    }
    EXPERIMENTAL("Experimental") {
        "neural_rendering" => row("Neural Rendering",
            "DLSS 5 lighting for RTX GPUs. Needs Windows and an upscaler. Uses a lot of GPU power and VRAM. \
             Download the runtimes on the launcher's System page first."),
        "neural_rendering_scale" => row("Neural Rendering resolution",
            "Lower values reduce GPU work and soften fine detail. Your display resolution stays the same.")
            .slider().when(|v| v("neural_rendering") > 0.0),
    }
    SCREEN("Screen") {
        "display_mode" => row("Display mode", "Alt+Enter switches between them while you play."),
        "resolution" => row("Resolution",
            "The game sets this once when it starts. Change it in the launcher before you play."),
        "frame_rate" => row("Frame rate limit",
            "A steady lower limit can feel smoother than a higher frame rate that jumps around."),
    }
    BRIGHTNESS("Brightness and HDR") {
        "gamma" => row("Gamma", "Higher values look darker.").slider().when(|v| v("hdr") == 0.0),
        "hdr" => row("HDR", "Turn on HDR in the Windows display settings first."),
        "hdr_peak_brightness" => row("Peak brightness",
            "Set this to your display's maximum brightness. Too high can turn highlights plain white.")
            .slider().when(|v| v("hdr") > 0.0),
        "hdr_brightness" => row("Picture brightness", "Overall brightness in HDR.").slider().when(|v| v("hdr") > 0.0),
        "hdr_black_level" => row("Black level", "Lower it for deeper blacks. Raise it if dark areas lose detail.")
            .slider().when(|v| v("hdr") > 0.0),
        "hdr_paper_white" => row("HUD brightness", "Brightness of the HUD, the menus and these overlays.")
            .slider().when(|v| v("hdr") > 0.0),
    }
    CAMERA("Camera") {
        "first_person" => row("First-person view",
            "Shows your character's view on foot and in vehicles. F7 switches views while you play. \
             Requires game version 1.0.2.1."),
        "first_person_fov" => row("First-person field of view",
            "How wide the view is, measured horizontally at 16:9. Zoom still works.")
            .slider().when(|v| v("first_person") > 0.0),
    }
    OVERLAYS("Overlays") {
        "panel_scale" => row("Performance overlay size",
            "Size of the F9 overlay. Large sizes shrink to fit your screen.").slider(),
        "panel_position" => row("Performance overlay position",
            "Choose which corner of the screen shows F9."),
        "menu_scale" => row("Settings menu size",
            "Resize the F10 menu and its text. The menu stays centered.").slider(),
        "overlay_opacity" => row("Overlay opacity",
            "Lower values show more of the game behind F9, F10 and notices. Text stays solid.").slider(),
        "perf_alerts" => row("Performance alerts",
            "Auto warns you when VRAM, memory or shader compilation lowers your FPS. \
             Always shows what is holding your FPS back at the top of the screen."),
    }
    CONTROLLER("Controller") {
        "left_stick_sensitivity" => row("Left stick sensitivity",
            "Below 100% also reduces movement speed and steering at full tilt.").slider(),
        "left_stick_curve" => row("Left stick response", "Quadratic gives finer control near the center of the stick."),
        "right_stick_sensitivity" => row("Right stick sensitivity",
            "Below 100% also lowers the top turn speed.").slider(),
        "right_stick_curve" => row("Right stick response",
            "Quadratic gives finer control near the center of the stick."),
    }
    RENDERING("Rendering") {
        "scaling_mode" => row("Render scale", "Render resolution when upscaling is TAAU.")
            .slider().when(|v| v("upscaler") == 0.0),
        "taa" => row("Temporal anti-aliasing",
            "Smooths jagged edges by blending several frames. Set to 0 to turn it off."),
        "motion_blur_limit" => row("Motion blur limit", "The longest streak the blur can make.")
            .when(|v| v("motion_blur") > 0.0),
        "motion_blur_scale" => row("Motion blur strength", "How strong the blur is.")
            .when(|v| v("motion_blur") > 0.0),
        "frame_warp_reach" => row("Frame Warp reach",
            "The most Frame Warp can turn the view in one frame. Above 1.9° the screen edges can blur.")
            .when(|v| v("frame_warp") > 0.0),
        "sync_interval" => row("Sync interval",
            "How many display refreshes each frame lasts. Only sets the frame rate when the game's limit is zero."),
    }
    SHADOWS("Shadows and ray tracing") {
        "directional_shadow_quality" => row("Sun shadows", "Quality of the sun's shadows."),
        "local_shadow_quality" => row("Local light shadows", "Quality of shadows cast by nearby lights."),
        "rt_directional_shadows" => row("Ray-traced sun shadows", "Quality of ray-traced shadows cast by the sun."),
        "rt_local_shadows" => row("Ray-traced local shadows", "Quality of ray-traced shadows cast by nearby lights."),
        "rt_lod_light_shadows" => row("Ray-traced distant lights",
            "Uses ray tracing for shadows cast by distant lights."),
        "rt_dynamic_shadows" => row("Ray-traced moving shadows", "Uses ray tracing for shadows of moving objects."),
        "bvh_quality" => row("Ray-tracing detail",
            "Quality of the structures the game uses to trace rays through the scene."),
        "directional_screen_space_shadow_quality" => row("On-screen sun shadows",
            "Quality of sun shadows calculated from what is visible on screen."),
        "world_height_shadow_quality" => row("Terrain shadows",
            "Quality of shadows calculated from the height of the terrain."),
        "shadow_alpha_shadow_quality" => row("See-through shadows", "Quality of shadows cast by see-through surfaces."),
        "shadow_alpha_tinted_shadows" => row("Tinted shadows", "Lets see-through surfaces tint their shadows."),
        "shadow_grass_shadows" => row("Grass shadows", "Quality of shadows cast by grass."),
        "shadow_long_shadows" => row("Long shadows", "Lets objects cast long shadows."),
        "shadow_particle_shadows" => row("Particle shadows", "Lets particles cast shadows."),
        "shadow_soft_shadows" => row("Soft shadows", "Quality of the soft edges of shadows."),
    }
    LIGHTING("Lighting and fog") {
        "global_illumination_quality" => row("Global illumination", "Quality of light that bounces off surfaces."),
        "volumetrics_quality" => row("Fog and light shafts", "Quality of effects such as fog and shafts of light."),
        "lighting_quality" => row("Lighting", "Quality of the lighting in the scene."),
        "volumetrics_lighting_quality" => row("Fog lighting",
            "Quality of the lighting in fog and other effects in the air."),
        "volumetrics_raymarch_resolution_unclamped" => row("Uncapped fog resolution",
            "Removes the resolution limit when tracing light through fog and similar effects."),
        "alpha_transmission" => row("Light through thin surfaces",
            "Quality of light passing through leaves, cloth and other thin surfaces."),
        "subsurface_scatter_quality" => row("Light under the skin",
            "Quality of light scattered just below surfaces such as skin."),
        "lens_flares_screen_res_div_exponent" => row("Lens flare resolution",
            "Resolution of lens flares as a fraction of the screen size.").reverse(),
        "timecycle_quality" => row("Time of day",
            "Quality of lighting and other effects that change with the time of day."),
    }
    WATER("Water and reflections") {
        "water_quality" => row("Water", "Quality of the water in the scene."),
        "reflection_quality" => row("Reflections", "Quality of reflections."),
        "mirror_quality" => row("Mirrors", "Quality of reflections in mirrors."),
        "water_lighting_quality" => row("Water lighting", "Quality of the lighting on water."),
        "water_reflection_res_x" => row("Water reflection width", "Width of the reflection on water, in pixels."),
        "water_reflection_res_y" => row("Water reflection height", "Height of the reflection on water, in pixels."),
        "water_reflection_ssr" => row("On-screen reflections on water",
            "Uses what is visible on screen to draw reflections on water."),
        "water_simulation_quality" => row("Water movement", "Quality of the water simulation."),
        "water_surface_wave_sim_quality" => row("Surface waves", "Quality of waves on the surface of the water."),
        "water_tessellation_quality" => row("Water surface detail",
            "How finely the game divides the water surface into shapes."),
        "ssro_sample_count" => row("Reflection and shading samples",
            "How many samples the game takes from the screen for reflections and shading where light is blocked."),
    }
    TEXTURES("Textures and distance") {
        "grass_lod" => row("Grass distance", "How far away grass keeps its detail.").slider(),
        "lod_scale" => row("Object distance", "How far away objects keep their detail.").slider(),
        "tex_lod_scale_global" => row("Texture distance", "How far away textures keep their detail.").slider(),
        "tex_lod_scale_mat_high" => row("High-detail material distance",
            "How far away textures on high-detail materials keep their detail.").slider(),
        "tex_lod_scale_mat_med" => row("Medium-detail material distance",
            "How far away textures on medium-detail materials keep their detail.").slider(),
        "tex_lod_scale_mat_low" => row("Low-detail material distance",
            "How far away textures on low-detail materials keep their detail.").slider(),
        "tex_lod_scale_buildings" => row("Building texture distance",
            "How far away building textures keep their detail.").slider(),
        "tex_lod_scale_objects" => row("Object texture distance",
            "How far away object textures keep their detail.").slider(),
        "tex_lod_scale_hd" => row("Detailed model texture distance",
            "How far away textures on high-detail models keep their detail.").slider(),
        "tex_lod_scale_orphan_hd" => row("Standalone model texture distance",
            "How far away textures keep their detail on high-detail models without a parent model.").slider(),
        "tex_lod_scale_lod" => row("Distant model textures",
            "How far away textures on distant models keep their detail.").slider(),
        "tex_lod_scale_slod1" => row("Far model textures, level 1",
            "How far away textures keep their detail on the first level of far models.").slider(),
        "tex_lod_scale_slod2" => row("Far model textures, level 2",
            "How far away textures keep their detail on the second level of far models.").slider(),
        "tex_lod_scale_slod3" => row("Far model textures, level 3",
            "How far away textures keep their detail on the third level of far models.").slider(),
        "tex_lod_scale_slod4" => row("Far model textures, level 4",
            "How far away textures keep their detail on the fourth level of far models.").slider(),
        "texture_quality" => row("Engine texture quality",
            "No part of the game is known to read this texture quality setting."),
        "texture_streaming_quality" => row("Texture streaming",
            "Quality of texture loading as you move through the world."),
        "max_tex_upgrades_per_frame" => row("Texture upgrades per frame",
            "How many textures can switch to a higher level of detail in one frame."),
        "manual_mip_bias" => row("Texture detail bias",
            "Negative values sharpen textures and positive values soften them.").reverse(),
        "decoration_resolution_shift" => row("Decoration texture resolution",
            "Resolution of decoration textures as a fraction of their full size.").reverse(),
        "small_cull_threshold" => row("Small object cutoff",
            "Objects smaller than this are hidden, so lower values keep more objects visible.").reverse(),
        "imposter_quality" => row("Distant stand-ins", "Quality of the flat images that stand in for distant objects."),
        "sharpen_intensity" => row("Engine sharpening",
            "No part of the game is known to read this extra sharpening strength.").slider(),
    }
    WORLD("World, vehicles and people") {
        "particle_quality" => row("Particles", "Quality of particles such as smoke, sparks and dust."),
        "tree_quality" => row("Trees", "Quality of the trees in the scene."),
        "vehicle_hd_count" => row("High-detail vehicles",
            "How many vehicles can appear in high detail at once.").slider(),
        "vehicle_lod_bias" => row("Vehicle detail bias", "Adjusts the level of detail the game chooses for vehicles."),
        "vehicle_max_texture_quality" => row("Vehicle texture limit", "Highest texture quality allowed for vehicles."),
        "damage_models_enabled" => row("Damage models", "Shows damage to vehicles and objects."),
        "ped_max_texture_quality" => row("Character texture limit", "Highest texture quality allowed for people."),
        "ped_prop_max_texture_quality" => row("Accessory texture limit",
            "Highest texture quality allowed for people's accessories."),
        "weapon_max_texture_quality" => row("Weapon texture limit", "Highest texture quality allowed for weapons."),
        "hair_gpu_memory_budget" => row("Hair memory budget", "How much GPU memory the game sets aside for hair."),
        "hair_simulation_quality" => row("Hair movement", "Quality of the hair simulation."),
        "fur_display_quality" => row("Fur", "Quality of the fur the game draws."),
        "tree_tessellation_enabled" => row("Extra tree geometry",
            "Divides tree surfaces into smaller shapes for finer detail."),
        "tessellation" => row("Surface detail", "How finely the game divides surfaces into smaller shapes."),
        "pom_quality" => row("Surface depth", "Quality of the depth effect that makes flat textures look uneven."),
        "decal_quality" => row("Decals", "Quality of markings applied to surfaces."),
        "deepsurface_quality" => row("Snow, mud and sand",
            "Quality of surfaces that change shape, such as snow, mud and sand."),
        "map_msaa" => row("Smooth map edges", "Uses multiple samples per pixel to smooth edges on the map."),
        "vrs_enabled" => row("Variable-rate shading",
            "Lets the GPU shade different parts of the picture at different levels of detail."),
        "async_compute_enabled" => row("Asynchronous compute",
            "Lets the game send calculations to a separate GPU queue."),
        "transfer_queues_enabled" => row("Transfer queues", "Lets the game use separate queues for data transfers."),
        "desired_fps" => row("Desired frame rate",
            "No part of the game is known to read this second frame rate setting."),
        "graphics_quality_preset" => row("Engine graphics preset",
            "No part of the game is known to read this graphics preset number."),
    }
}

pub(super) fn words(key: &str) -> Words {
    if let Some(e) = entry(key) {
        return e.words;
    }
    match definitions().find(|s| s.key == key) {
        Some(s) => Words { label: s.label, about: s.about },
        None => Words { label: "", about: "" },
    }
}

pub(super) fn choice(key: &str, text: &'static str) -> Cow<'static, str> {
    Cow::Borrowed(match (key, text) {
        ("panel_position", "top-left") => "Top left",
        ("panel_position", "top-right") => "Top right",
        ("panel_position", "bottom-left") => "Bottom left",
        ("panel_position", "bottom-right") => "Bottom right",
        ("upscaler", "off") => "TAAU",
        ("upscaler_sharpening", "1") => "1.0",
        ("texture_detail", "1 level down") => "Half",
        ("texture_detail", "2 levels down") => "Quarter",
        ("decoration_resolution_shift" | "lens_flares_screen_res_div_exponent", shift) => match shift {
            "0" => "Full",
            "1" => "Half",
            "2" => "Quarter",
            "3" => "1/8",
            "4" => "1/16",
            _ => shift,
        },
        ("resolution", _) => return text.replace('x', "×").into(),
        ("hdr_peak_brightness" | "hdr_paper_white", _) => return format!("{text} nits").into(),
        ("first_person_fov" | "frame_warp_reach", _) => return format!("{text}°").into(),
        (_, "dlss") => "DLSS",
        (_, "fsr") => "FSR",
        (_, "xess") => "XeSS",
        (_, "rcas") => "RCAS",
        (_, "cas") => "CAS",
        (_, "nis") => "NIS",
        (_, "off") => "Off",
        (_, "on") => "On",
        (_, "boost") => "Boost",
        (_, "full") => "Full",
        (_, "native") => "Native",
        (_, "ultra quality") => "Ultra quality",
        (_, "quality") => "Quality",
        (_, "balanced") => "Balanced",
        (_, "performance") => "Performance",
        (_, "ultra performance") => "Ultra performance",
        (_, "borderless") => "Borderless",
        (_, "windowed") => "Windowed",
        (_, "linear") => "Linear",
        (_, "quadratic") => "Quadratic",
        (_, "auto") => "Auto",
        (_, "always") => "Always",
        (_, "low") => "Low",
        (_, "medium") => "Medium",
        (_, "high") => "High",
        (_, "ultra") => "Ultra",
        _ => text,
    })
}

pub(super) fn kind(def: &Setting) -> Kind {
    match def.choices {
        _ if def.key == "resolution" => Kind::Fixed,
        [a, b] if (a.text, b.text) == ("off", "on") => Kind::Switch,
        _ => entry(def.key).map_or(Kind::Stepper, |e| e.kind),
    }
}

pub(super) fn order(def: &Setting) -> Vec<usize> {
    let mut indices: Vec<_> = (0..def.choices.len()).collect();
    indices.sort_unstable_by(|&a, &b| def.choices[a].value.total_cmp(&def.choices[b].value));
    if entry(def.key).is_some_and(|e| e.descending) {
        indices.reverse();
    }
    // The game encodes full resolution as zero, before all the fractions.
    if def.key == "scaling_mode" {
        indices.rotate_left(1);
    }
    indices
}

pub(super) fn relevant(key: &str, value: &dyn Fn(&str) -> f64) -> bool {
    entry(key).is_none_or(|e| (e.visible)(value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::controls;

    #[test]
    fn every_setting_and_control_appears_once_with_short_distinct_copy() {
        let mut expected: Vec<_> = definitions()
            .filter(|s| (!s.at_launch() && !s.ini_only()) || s.key == "resolution")
            .map(|s| Item::Option(s.key))
            .collect();
        expected.extend([
            Id::AimSensitivity, Id::StickSensitivity, Id::InvertY, Id::SprintMode, Id::KeyboardDriving,
            Id::VehicleAutoCenter, Id::NativeActions, Id::WheelWeaponSwitch, Id::AutoPadLayout,
            Id::PromptStyle, Id::ResetDefaults,
        ].map(Item::Control));
        expected.extend((0..mnk::CONTROLS.len()).map(|i| Item::Control(Id::Bind(i))));

        for tab in Tab::ALL {
            let mut labels = std::collections::HashSet::new();
            for &item in groups(tab).iter().flat_map(|g| g.items) {
                let at = expected.iter().position(|&i| i == item)
                    .unwrap_or_else(|| panic!("unknown or repeated row {item:?} in {tab:?}"));
                expected.swap_remove(at);
                let (label, about) = match item {
                    Item::Option(key) => {
                        let w = words(key);
                        (w.label, w.about)
                    }
                    Item::Control(id) => controls::words(id),
                };
                assert!((1..=34).contains(&label.chars().count()), "{tab:?}: {label}");
                assert!((1..=200).contains(&about.chars().count()), "{label}: {about}");
                assert!(labels.insert(label), "duplicate {label} in {tab:?}");
            }
        }
        assert!(expected.is_empty(), "missing rows: {expected:?}");
    }

    #[test]
    fn controls_match_the_actual_ranges() {
        for def in definitions() {
            if let [off, on] = def.choices && (off.text, on.text) == ("off", "on") {
                assert_eq!(kind(def), Kind::Switch, "{}", def.key);
            } else if def.choices.iter().all(|c| c.text.ends_with('%')) {
                assert_eq!(kind(def), Kind::Slider, "{}", def.key);
            }
        }
        let control = |key: &str| kind(definitions().find(|s| s.key == key).unwrap());
        assert_eq!(control("resolution"), Kind::Fixed);
        assert_eq!(control("rt_directional_shadows"), Kind::Stepper);
        assert_eq!(control("first_person_fov"), Kind::Slider);
        assert_eq!(choice("upscaler", "off"), "TAAU");
        assert_eq!(choice("hdr_paper_white", "150"), "150 nits");
        assert_eq!(choice("first_person_fov", "90"), "90°");
    }

    #[test]
    fn all_choices_are_reachable_and_right_increases_detail() {
        for def in definitions() {
            let mut indices = order(def);
            indices.sort_unstable();
            assert_eq!(indices, (0..def.choices.len()).collect::<Vec<_>>(), "{}", def.key);
        }
        let steps = |key: &str| {
            let def = definitions().find(|s| s.key == key).unwrap();
            order(def).into_iter().map(|i| choice(key, def.choices[i].text)).collect::<Vec<_>>()
        };
        assert_eq!(steps("texture_detail"), ["Quarter", "Half", "Full"]);
        assert_eq!(steps("upscaler_mode"), [
            "Ultra performance", "Performance", "Balanced", "Quality", "Ultra quality", "Native",
        ]);
        assert_eq!(steps("neural_rendering_scale"), ["25%", "50%", "75%", "100%"]);
        assert_eq!(steps("perf_alerts"), ["Off", "Auto", "Always"]);
        assert_eq!(steps("display_mode"), ["Windowed", "Borderless"]);
        let scales = steps("scaling_mode");
        assert_eq!(scales[0], "1/2");
        assert_eq!(scales.last().unwrap(), "1/1");
    }

    #[test]
    fn visibility_follows_effective_values() {
        for (key, parent, shown_when_on) in [
            ("upscaler_mode", "upscaler", true),
            ("upscaler_sharpening", "upscaler", true),
            ("scaling_mode", "upscaler", false),
            ("frame_generator", "frame_generation", true),
            ("neural_rendering_scale", "neural_rendering", true),
            ("gamma", "hdr", false),
            ("hdr_peak_brightness", "hdr", true),
            ("hdr_brightness", "hdr", true),
            ("hdr_black_level", "hdr", true),
            ("hdr_paper_white", "hdr", true),
            ("first_person_fov", "first_person", true),
            ("motion_blur_limit", "motion_blur", true),
            ("motion_blur_scale", "motion_blur", true),
            ("frame_warp_reach", "frame_warp", true),
        ] {
            for value in [0.0, 1.0] {
                let shown = relevant(key, &|read| {
                    assert_eq!(read, parent, "{key}");
                    value
                });
                assert_eq!(shown, (value > 0.0) == shown_when_on, "{key} with {parent} = {value}");
            }
        }
        for upscaler in [0.0, 1.0, 2.0, 3.0] {
            for strength in [0.0, 0.1] {
                let shown = relevant("upscaler_sharpener", &|key| match key {
                    "upscaler" => upscaler,
                    "upscaler_sharpening" => strength,
                    _ => panic!("unexpected dependency {key}"),
                });
                assert_eq!(shown, upscaler > 0.0 && strength > 0.0);
            }
        }
    }
}
