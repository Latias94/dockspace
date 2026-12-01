struct ViewportUniforms {
    fit: vec2f,
    elapsed: f32,
}

@group(0) @binding(0) var<uniform> viewport: ViewportUniforms;

struct Face {
    normal: vec3f,
    tangent: vec3f,
    color: vec3f,
}

const FACES = array(
    Face(vec3f(0.0, 0.0, 1.0), vec3f(1.0, 0.0, 0.0), vec3f(0.31, 0.66, 0.98)),
    Face(vec3f(0.0, 0.0, -1.0), vec3f(1.0, 0.0, 0.0), vec3f(0.86, 0.44, 0.67)),
    Face(vec3f(1.0, 0.0, 0.0), vec3f(0.0, 0.0, -1.0), vec3f(0.99, 0.62, 0.27)),
    Face(vec3f(-1.0, 0.0, 0.0), vec3f(0.0, 0.0, 1.0), vec3f(0.22, 0.80, 0.65)),
    Face(vec3f(0.0, 1.0, 0.0), vec3f(1.0, 0.0, 0.0), vec3f(0.92, 0.83, 0.38)),
    Face(vec3f(0.0, -1.0, 0.0), vec3f(1.0, 0.0, 0.0), vec3f(0.63, 0.55, 0.96)),
);

const CORNERS = array(
    vec2f(-1.0, -1.0), vec2f(1.0, -1.0), vec2f(1.0, 1.0),
    vec2f(-1.0, -1.0), vec2f(1.0, 1.0), vec2f(-1.0, 1.0),
);

struct VertexOutput {
    @builtin(position) position: vec4f,
    @location(0) color: vec3f,
}

fn rotate(point: vec3f, yaw: f32, pitch: f32) -> vec3f {
    let yaw_sin = sin(yaw);
    let yaw_cos = cos(yaw);
    let pitch_sin = sin(pitch);
    let pitch_cos = cos(pitch);
    let turned = vec3f(
        yaw_cos * point.x + yaw_sin * point.z,
        point.y,
        yaw_cos * point.z - yaw_sin * point.x,
    );
    return vec3f(
        turned.x,
        pitch_cos * turned.y - pitch_sin * turned.z,
        pitch_sin * turned.y + pitch_cos * turned.z,
    );
}

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOutput {
    let face = FACES[index / 6u];
    let corner = CORNERS[index % 6u];
    let bitangent = cross(face.normal, face.tangent);
    let point = 0.65 * (face.normal + corner.x * face.tangent + corner.y * bitangent);
    let yaw = 0.55 + viewport.elapsed * 0.8;
    let pitch = 0.40 + viewport.elapsed * 0.55;
    let rotated = rotate(point, yaw, pitch);
    let normal = rotate(face.normal, yaw, pitch);

    // Project from a camera on +Z into WebGPU's [0, 1] depth range.
    let depth = 3.0 - rotated.z;
    let near = 0.1;
    let far = 10.0;
    let clip_depth = far * (depth - near) / (far - near);
    let diffuse = max(dot(normal, normalize(vec3f(0.8, 1.0, 1.5))), 0.0);
    var out: VertexOutput;
    out.position = vec4f(2.0 * viewport.fit * rotated.xy, clip_depth, depth);
    out.color = face.color * (0.42 + 0.58 * diffuse);
    return out;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4f {
    return vec4f(in.color, 1.0);
}
