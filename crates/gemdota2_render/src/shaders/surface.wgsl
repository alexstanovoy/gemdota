@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var<storage, read> slots: array<GpuSlot>;
@group(0) @binding(2) var<storage, read> bones: array<GpuBone>;
@group(0) @binding(3) var<storage, read> materials: array<GpuMaterial>;
@group(0) @binding(4) var repeat_sampler: sampler;
@group(1) @binding(0) var colors: texture_2d_array<f32>;
@group(1) @binding(1) var normals: texture_2d_array<f32>;
@group(1) @binding(2) var mask_one: texture_2d_array<f32>;
@group(1) @binding(3) var mask_two: texture_2d_array<f32>;
@group(1) @binding(4) var fresnel_warp: texture_2d_array<f32>;
@group(1) @binding(5) var diffuse_warp: texture_2d_array<f32>;
@group(1) @binding(6) var layer_one:texture_2d_array<f32>;
@group(1) @binding(7) var layer_two:texture_2d_array<f32>;
@group(1) @binding(8) var layer_three:texture_2d_array<f32>;
@group(2) @binding(4) var background:texture_2d<f32>;
@group(2) @binding(5) var bed:texture_depth_2d;
@group(2) @binding(0) var sight: texture_2d<f32>;
@group(2) @binding(1) var clamp_sampler: sampler;
@group(2) @binding(2) var shadow: texture_depth_2d;
@group(2) @binding(3) var compare: sampler_comparison;

override fixed_skin: bool = false;

struct Vertex {
    @location(0) position: vec4i,
    @location(1) normal: vec4f,
    @location(2) tangent: vec4f,
    @location(3) uv: vec2f,
    @location(4) joints: vec4u,
    @location(5) weights: vec4u,
    @location(6) blend: vec4f,
    @location(7) instance: vec2u,
    @location(8) paint:vec4f,
    @location(9) softness:vec4f,
}

struct Interpolants {
    @builtin(position) clip: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) tangent: vec4f,
    @location(3) uv: vec2f,
    @location(4) tint: vec4f,
    @location(5) blend: vec4f,
    @location(6) @interpolate(flat) material: u32,
    @location(7) @interpolate(flat) owner: u32,
    @location(8) softness:vec4f,
}

fn rotate(q: vec4f, p: vec3f) -> vec3f {
    return p + 2.0 * cross(q.xyz, cross(q.xyz, p) + q.w * p);
}

fn vertex(v: Vertex, projection: mat4x4f) -> Interpolants {
    let slot = slots[v.instance.x];
    let t = f32(frame.fraction) / 65536.0;
    var rotation = normalize(mix(slot.rotation_from, slot.rotation_to, t));
    let yaw = facing(slot, frame.fraction);
    if yaw != 0 {
        let half_angle = f32(yaw) * (3.141592653589793 / 65536.0);
        let twist = rotation * cos(half_angle);
        rotation = twist + vec4f(-rotation.y, rotation.x, rotation.w, -rotation.z) * sin(half_angle);
    }
    let position = vec3f(v.position.xyz) / 65536.0;
    var local = position;
    var normal = v.normal.xyz;
    var tangent = v.tangent.xyz;
    if any(v.weights != vec4u(0u)) {
        let pose = deform(v.position.xyz, v.joints, v.weights, slot.palette, fixed_skin);
        local = select(vec4f(position, 1.0) * pose.matrix, vec3f(pose.exact) / 65536.0, fixed_skin);
        normal = vec4f(normal, 0.0) * pose.matrix;
        tangent = vec4f(tangent, 0.0) * pose.matrix;
    }
    let scale = mix(slot.scale.x, slot.scale.y, t);
    let world = rotate(rotation, local * scale) + vec3f(origin(slot, frame.fraction)) / 65536.0;
    return Interpolants(projection * vec4f(world, 1.0), world, rotate(rotation, normal),
        vec4f(rotate(rotation, tangent), v.tangent.w), v.uv, slot.tint*v.paint, v.blend, v.instance.y, v.instance.x,v.softness);
}

@vertex fn world_vertex(v: Vertex) -> Interpolants { return vertex(v, frame.camera); }
@vertex fn shadow_vertex(v: Vertex) -> Interpolants { return vertex(v, frame.light_camera); }

fn decode_color(color: vec4f, ycocg: bool) -> vec4f {
    if !ycocg { return color; }
    let scale = floor(color.b * 255.0 / 8.0) + 1.0;
    let chroma = (color.rg - 128.0 / 255.0) / scale;
    let rgb = saturate(color.aaa + vec3f(chroma.x - chroma.y, chroma.y, -chroma.x - chroma.y));
    let linear = select(pow((rgb + 0.055) / 1.055, vec3f(2.4)), rgb / 12.92, rgb <= vec3f(0.04045));
    return vec4f(linear, 1.0);
}

fn terrain_sample(page:texture_2d_array<f32>,uv:vec2f,du:vec2f,dv:vec2f,tr:vec4f,tint:vec4f,index:u32)->vec4f{
    let basis=mat2x2f(tr.xy,vec2f(-tr.y,tr.x));
    let p=basis*(uv-0.5)+0.5;
    let c=textureSampleGrad(page,repeat_sampler,fract(p)*tr.zw,index,(basis*du)*tr.zw,(basis*dv)*tr.zw);
    return decode_color(c,tint.a>0.0)*vec4f(tint.rgb,1.0);
}

fn modulation(x:f32,mask:f32,softness:f32)->f32{
    let s=max(0.5*softness,0.0001);
    return smoothstep(max(0.0,mask-s),min(1.0,mask+s),x);
}

fn albedo(i: Interpolants, m: GpuMaterial) -> vec4f {
    let layer = m.layers.x;
    let uv = fract(i.uv) * m.uv_main.xy;
    let du = dpdx(i.uv) * m.uv_main.xy;
    let dv = dpdy(i.uv) * m.uv_main.xy;
    let packed = m.lookups.z != 0u;
    let dx=dpdx(i.uv);
    let dy=dpdy(i.uv);
    if m.flags.x==3u && m.uv_transform[0].z>0.0 {
        let a=terrain_sample(colors,i.uv,dx,dy,m.uv_transform[0],m.terrain_tint[0],m.indices.x);
        let b=terrain_sample(layer_one,i.uv,dx,dy,m.uv_transform[1],m.terrain_tint[1],m.indices.y);
        let c=terrain_sample(layer_two,i.uv,dx,dy,m.uv_transform[2],m.terrain_tint[2],m.indices.z);
        let d=terrain_sample(layer_three,i.uv,dx,dy,m.uv_transform[3],m.terrain_tint[3],m.indices.w);
        let y=modulation(i.blend.x,b.a,i.softness.x);
        let z=min(1.0-y,modulation(i.blend.y,c.a,i.softness.y));
        let w=min(1.0-y-z,modulation(i.blend.z,d.a,i.softness.z));
        return vec4f(a.rgb*(1.0-y-z-w)+b.rgb*y+c.rgb*z+d.rgb*w,1);
    }
    let first = decode_color(textureSampleGrad(colors, repeat_sampler, uv, layer, du, dv), packed);
    if m.flags.x != 3u { return first; }
    return first * i.blend.x
         + decode_color(textureSampleGrad(colors, repeat_sampler, uv, layer + 1u, du, dv), packed) * i.blend.y
         + decode_color(textureSampleGrad(colors, repeat_sampler, uv, layer + 2u, du, dv), packed) * i.blend.z
         + decode_color(textureSampleGrad(colors, repeat_sampler, uv, layer + 3u, du, dv), packed) * i.blend.w;
}

fn coverage(i: Interpolants, m: GpuMaterial) -> vec4f {
    let color = albedo(i, m);
    let alpha = color.a * i.tint.a * m.tint.a;
    return vec4f(color.rgb, alpha);
}

@fragment fn shadow_fragment(i: Interpolants) {
    let m = materials[i.material];
    let slot=slots[i.owner];
    if coverage(i, m).a < m.secondary_cutoff.w || (slot.response.x == 1.0 && slot.status.a == 1.0) { discard; }
}

fn decode_normal(value: vec4f, packing: u32) -> vec3f {
    if packing == 1u { return value.xyz * 2.0 - 1.0; }
    if packing == 4u {
        let h = vec2f(value.r + value.g - 256.0 / 255.0, value.r - value.g);
        return vec3f(h, 1.0 - abs(h.x) - abs(h.y));
    }
    let xy = select(value.rg, value.ag, packing == 3u) * 2.0 - 1.0;
    return vec3f(xy, sqrt(max(1.0 - dot(xy, xy), 0.0)));
}

struct Surface {
    color: vec3f,
    normal: vec3f,
    specular: vec3f,
    exponent: f32,
    rim: vec3f,
    emission: vec3f,
    diffuse: vec3f,
}

fn evaluate(i: Interpolants, m: GpuMaterial, base: vec3f, front: bool, eye: vec3f) -> Surface {
    let du = dpdx(i.uv);
    let dv = dpdy(i.uv);
    var n = normalize(select(-i.normal, i.normal, front));
    if m.flags.y != 0u {
        let raw = textureSampleGrad(normals, repeat_sampler, fract(i.uv) * m.uv_main.zw, m.layers.y, du * m.uv_main.zw, dv * m.uv_main.zw);
        let t = normalize(i.tangent.xyz - n * dot(n, i.tangent.xyz));
        let b = cross(n, t) * i.tangent.w;
        n = normalize(mat3x3f(t, b, n) * decode_normal(raw, m.flags.y));
    }
    var a = vec4f(0.0);
    var b = vec4f(1.0);
    if m.flags.z != 0u { a = textureSampleGrad(mask_one, repeat_sampler, fract(i.uv) * m.uv_masks.xy, m.layers.z, du * m.uv_masks.xy, dv * m.uv_masks.xy); }
    if m.flags.w != 0u { b = textureSampleGrad(mask_two, repeat_sampler, fract(i.uv) * m.uv_masks.zw, m.layers.w, du * m.uv_masks.zw, dv * m.uv_masks.zw); }
    var tint = m.tint.rgb * i.tint.rgb;
    var specular = m.specular_exponent.rgb;
    var exponent = m.specular_exponent.w;
    var emission = m.emission.rgb;
    var rim = m.rim.rgb;
    let nl = dot(n, frame.light.xyz);
    var diffuse = vec3f(saturate(nl));
    if m.flags.x == 1u {
        let paint = base * tint;
        let metal = max(a.b, m.floors.x);
        let nv = saturate(dot(n, eye));
        var fresnel = vec3f(1.0 - nv, 1.0, 1.0);
        if m.lookups.x != 0xffffffffu {
            fresnel = textureSampleLevel(fresnel_warp, clamp_sampler, vec2f(nv, 0.5) * m.uv_warps.xy, m.lookups.x, 0.0).rgb;
        }
        if m.lookups.y != 0xffffffffu {
            let lookup = vec2f(saturate(nl * 0.5 + 0.5), 0.5);
            let warp = textureSampleLevel(diffuse_warp, clamp_sampler, lookup * m.uv_warps.zw, m.lookups.y, 0.0).rgb;
            diffuse = mix(diffuse, warp, max(a.g, m.factors.x));
        }
        specular = mix(paint, specular, b.b) * max(b.r, m.floors.z) * max(fresnel.b, metal);
        exponent *= max(b.a, m.floors.w);
        rim *= b.g * fresnel.r * (1.0 - metal);
        emission *= max(a.a, m.floors.y);
        tint *= 1.0 - metal;
    } else if m.flags.x == 2u {
        if m.flags.z != 0u { tint = mix(m.secondary_cutoff.rgb, tint, a.g); }
        specular *= b.r;
        emission *= b.g;
    }
    return Surface(base * tint, n, specular, max(1.0, exponent), rim, base * emission, diffuse);
}

fn shadow_visibility(world: vec3f) -> f32 {
    let clip = frame.light_camera * vec4f(world, 1.0);
    let p = clip.xyz / clip.w;
    let uv = p.xy * vec2f(0.5, -0.5) + 0.5;
    let inside = all(uv >= vec2f(0.0)) && all(uv <= vec2f(1.0)) && p.z >= 0.0 && p.z <= 1.0;
    return select(1.0, textureSampleCompare(shadow, compare, uv, p.z), inside);
}

fn water(i:Interpolants,m:GpuMaterial,v:vec3f,flow_sample:vec4f)->vec3f {
    let uv=i.world.xy/m.water[0].x;
    let noise=textureSampleLevel(mask_one,repeat_sampler,i.world.xy*m.water[1].x,m.layers.z,0.).r;
    let t=fract(frame.time.x/m.water[0].y+noise*m.water[1].y);
    let flow=(2.0*flow_sample.rg-1.0)*m.water[0].z;
    let n0=textureSampleLevel(normals,repeat_sampler,uv-flow*t,m.layers.y,0.);
    let n1=textureSampleLevel(normals,repeat_sampler,uv-flow*fract(t+0.5),m.layers.y,0.);
    let normal=decode_normal(mix(n1,n0,1.0-abs(2.0*t-1.0)),m.flags.y);
    let n=normalize(vec3f(normal.xy*m.water[0].w,normal.z));
    let refraction=m.water[3];
    let reflection=m.water[2];
    var st=i.clip.xy/frame.viewport+n.xy*refraction.a;
    var floor_z=textureLoad(bed,vec2i(clamp(st*frame.viewport,vec2f(0.),frame.viewport-1.0)),0);
    if floor_z<i.clip.z {st=i.clip.xy/frame.viewport;floor_z=textureLoad(bed,vec2i(i.clip.xy),0);}
    let src=textureSampleLevel(background,clamp_sampler,st,0.).rgb;
    // Perspective depth is affine in 1/w. Solve the camera-space thickness
    // using clip z at the eye as its coefficient.
    let coefficient=(frame.camera*vec4f(vec3f(frame.eye.xyz)/65536.,1.)).z;
    let inverse_depth=i.clip.w+(floor_z-i.clip.z)/select(-1.,coefficient,coefficient!=0.);
    let thickness=max(0.,1./max(0.000001,inverse_depth)-1./i.clip.w);
    let transmission=exp(-thickness/m.water[4].w);
    let refracted=mix(m.water[4].rgb,src*refraction.rgb,transmission);
    let f0=m.water[1].z;
    let fresnel=f0+(1.-f0)*pow(1.-saturate(dot(n,v)),5.);
    return mix(refracted,reflection.rgb,saturate(fresnel*reflection.a));
}

struct Pixel {
    @location(0) color:vec4f,
    @location(1) selection:vec4f,
}

fn finish(slot:GpuSlot, color:vec4f, n:vec3f, eye:vec3f, light:vec3f) -> vec4f {
    let mode=u32(slot.response.x);
    if mode==0u || slot.status.w==0.0 {return color;}
    let gray=dot(color.rgb, vec3f(0.2126,0.7152,0.0722));
    let rim=pow(1.0-saturate(dot(n,eye)),max(1.0,slot.response.w))*slot.response.z;
    let tint=slot.status.rgb;
    var rgb=color.rgb;
    var opacity=1.0;
    switch mode {
        case 1u: {rgb=gray*tint+rim*tint; opacity=slot.response.y;}
        case 2u: {rgb=(color.rgb+rim)*tint; opacity=slot.response.y;}
        case 3u: {rgb=gray*tint;}
        case 4u: {
            let spec=pow(saturate(dot(n,normalize(light+eye))),max(1.0,slot.response.w));
            rgb=(color.rgb+rim)*tint+vec3f(spec*slot.response.z);
        }
        default: {}
    }
    return mix(color,vec4f(rgb,color.a*opacity),slot.status.a);
}

@fragment fn world_fragment(i: Interpolants, @builtin(front_facing) front: bool) -> Pixel {
    let m = materials[i.material];
    let base = coverage(i, m);
    let eye = normalize(vec3f(frame.eye.xyz) / 65536.0 - i.world);
    let s = evaluate(i, m, base.rgb, front, eye);
    let uv = (i.world.xy - frame.fog_bounds.xy) / frame.fog_bounds.zw;
    let visibility = textureSample(sight, clamp_sampler, uv).r;
    let shadow_factor = shadow_visibility(i.world);
    var color = s.color;
    if m.flags.x == 4u {color=water(i,m,eye,base);} else if m.flags.x != 0u {
        let light = frame.light.xyz;
        let spec = pow(saturate(dot(s.normal, normalize(light + eye))), s.exponent);
        let direct = frame.sun_exposure.rgb * shadow_factor * s.diffuse;
        color = s.color * (frame.ambient_fog.rgb * m.factors.y + direct) + direct * spec * s.specular
              + s.rim + s.emission;
    }
    if base.a < m.secondary_cutoff.w { discard; }
    // Cutout rejects a sample. Every surviving opaque sample fully covers it.
    let alpha = select(base.a, 1.0, m.lookups.w != 0u);
    let owner=slots[i.owner];
    let pixel=finish(owner,vec4f(color,alpha),s.normal,eye,frame.light.xyz);
    if pixel.a <= 0.0 {discard;}
    return Pixel(vec4f(pixel.rgb*mix(frame.ambient_fog.w, 1.0, visibility),pixel.a), owner.outline);
}
