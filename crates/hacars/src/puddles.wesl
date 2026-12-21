// Asphalt under water, which mirrors what the camera below the road sees (`puddles.rs`).

import bevy_pbr::render::{
    forward_io::{VertexOutput, FragmentOutput},
    mesh_view_bindings::view,
    pbr_fragment::pbr_input_from_standard_material,
    pbr_functions::{apply_pbr_lighting, main_pass_post_lighting_processing},
};

struct Mirrored {
    // Where the player's camera is, and how high the road is that's mirrored in.
    eye: vec3<f32>,
    height: f32,
    // 0 while there's no picture to show.
    strength: f32,
    // How rough the road is where no water stands.
    damp: f32,
}

@group(3) @binding(100) var<uniform> mirrored: Mirrored;
@group(3) @binding(101) var picture: texture_2d<f32>;
@group(3) @binding(102) var picture_sampler: sampler;

const STREAK_STEPS: i32 = 20;

fn seen(uv: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(picture, picture_sampler, clamp(uv, vec2(0.001), vec2(0.999)), 0.0).rgb;
}

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    var pbr = pbr_input_from_standard_material(in, is_front);
    let rough = pbr.material.perceptual_roughness;
    // Other cameras see this road too, and the picture isn't theirs. And it only fits what
    // lies as high as the road it was taken for.
    var on = mirrored.strength * (1.0 - smoothstep(0.10, 0.40, abs(in.world_position.y - mirrored.height)));
    if distance(view.world_position.xyz, mirrored.eye) > 0.05 {
        on = 0.0;
    }
    let water = clamp((mirrored.damp - rough) / (mirrored.damp - 0.05), 0.0, 1.0);
    // The picture takes the place of the reflections from the cube.
    pbr.material.perceptual_roughness = mix(rough, mirrored.damp, on);

    var out: FragmentOutput;
    out.color = apply_pbr_lighting(pbr);

    if on > 0.0 {
        let uv = (in.position.xy - view.viewport.xy) / view.viewport.zw;
        // Ripples push the picture about, less so far away.
        let away = distance(view.world_position.xyz, in.world_position.xyz);
        let push = (pbr.N.xz - pbr.world_normal.xz) * 0.55 / max(away, 4.0);
        let grazing = 1.0 - max(dot(pbr.world_normal, pbr.V), 0.0);
        // More than water really mirrors from above, or one would hardly see it from a car.
        let share = 0.06 + 0.94 * pow(grazing, 3.5);

        let still = seen(uv + push);
        // Damp asphalt smears it, up and down far more than sideways.
        // What's brighter than a lamp, such as the sun in chrome, would only leave grains.
        var smeared = vec3(0.0);
        var sum = 0.0;
        let dice = fract(52.9829189 * fract(dot(in.position.xy, vec2(0.06711056, 0.00583715))));
        for (var i = 0; i < STREAK_STEPS; i++) {
            let t = (f32(i) + dice) / f32(STREAK_STEPS) * 2.0 - 1.0;
            let weight = exp(-3.0 * t * t);
            smeared += weight * min(seen(uv + push * 2.0 + vec2(0.0, t * 0.16)), vec3(6.0));
            sum += weight;
        }
        smeared /= sum;

        let wet = mix(out.color.rgb + smeared * share * 0.35, out.color.rgb * 0.6 + still * share, water);
        out.color = vec4(mix(out.color.rgb, wet, on), out.color.a);
    }

    out.color = main_pass_post_lighting_processing(pbr, out.color);
    return out;
}
