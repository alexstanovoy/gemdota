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

struct StaticVertexIn {
    @location(0) position: vec3f,
    @location(1) normal_oct: vec2f,
    @location(2) tangent_oct: vec2i,
    @location(3) uv: vec2f,
    @location(4) color: vec4f,
    @location(7) instance: vec2u,
}

struct TerrainVertexIn {
    @location(0) position: vec3f,
    @location(1) normal_oct: vec2f,
    @location(2) tangent_oct: vec2i,
    @location(3) uv: vec2f,
    @location(4) color: vec4f,
    @location(5) blend: vec4f,
    @location(6) softness: vec4f,
    @location(7) instance: vec2u,
}

fn decode_oct(p: vec2f) -> vec3f {
    var v = vec3f(p.x, p.y, 1.0 - abs(p.x) - abs(p.y));
    if v.z < 0.0 {
        let folded = (1.0 - abs(v.yx)) * select(vec2f(-1.0), vec2f(1.0), v.xy >= vec2f(0.0));
        v = vec3f(folded.x, folded.y, v.z);
    }
    return normalize(v);
}

fn decode_tangent_oct(packed: vec2i) -> vec4f {
    let sign_bit = (packed.x & 1) != 0;
    let qx = packed.x >> 1u;
    let p = vec2f(f32(qx) / 16383.0, f32(packed.y) / 32767.0);
    return vec4f(decode_oct(p), select(1.0, -1.0, sign_bit));
}

fn srgb_to_linear_rgb(c: vec3f) -> vec3f {
    let s = clamp(c, vec3f(0.0), vec3f(1.0));
    return select(
        pow(max((s + 0.055) / 1.055, vec3f(1e-6)), vec3f(2.4)),
        s / 12.92,
        s <= vec3f(0.04045),
    );
}

fn static_vertex_common(
    position: vec3f,
    normal_oct: vec2f,
    tangent_oct: vec2i,
    uv: vec2f,
    color: vec4f,
    blend: vec4f,
    softness: vec4f,
    instance: vec2u,
    projection: mat4x4f,
) -> Interpolants {
    let slot = slots[instance.x];
    let t = f32(frame.fraction) / 65536.0;
    let rotation = normalize(mix(slot.rotation_from, slot.rotation_to, t));
    let scale = mix(slot.scale.x, slot.scale.y, t);
    let world = rotate(rotation, position * scale) + vec3f(origin(slot, frame.fraction)) / 65536.0;
    let n = decode_oct(normal_oct);
    let tan = decode_tangent_oct(tangent_oct);
    let paint = vec4f(srgb_to_linear_rgb(color.rgb), color.a);
    return Interpolants(
        projection * vec4f(world, 1.0),
        world,
        rotate(rotation, n),
        vec4f(rotate(rotation, tan.xyz), tan.w),
        uv,
        slot.tint * paint,
        blend,
        instance.y,
        instance.x,
        softness,
    );
}

@vertex fn world_static_vertex(v: StaticVertexIn) -> Interpolants {
    return static_vertex_common(
        v.position, v.normal_oct, v.tangent_oct, v.uv, v.color,
        vec4f(0.0), vec4f(0.5), v.instance, frame.camera,
    );
}

@vertex fn shadow_static_vertex(v: StaticVertexIn) -> Interpolants {
    return static_vertex_common(
        v.position, v.normal_oct, v.tangent_oct, v.uv, v.color,
        vec4f(0.0), vec4f(0.5), v.instance, frame.light_camera,
    );
}

@vertex fn world_terrain_vertex(v: TerrainVertexIn) -> Interpolants {
    return static_vertex_common(
        v.position, v.normal_oct, v.tangent_oct, v.uv, v.color,
        v.blend, v.softness, v.instance, frame.camera,
    );
}

@vertex fn shadow_terrain_vertex(v: TerrainVertexIn) -> Interpolants {
    return static_vertex_common(
        v.position, v.normal_oct, v.tangent_oct, v.uv, v.color,
        v.blend, v.softness, v.instance, frame.light_camera,
    );
}

struct LayerSample {
    color:vec4f,
    normal:vec3f,
}

fn terrain_sample(page:texture_2d_array<f32>, bump:texture_2d_array<f32>, uv:vec2f, du:vec2f, dv:vec2f,
                  m:GpuMaterial, k:u32) -> LayerSample {
    let tr=m.uv_transform[k];
    let movement=m.terrain_scroll[k];
    let basis=mat2x2f(tr.xy,vec2f(-tr.y,tr.x));
    let p=fract(basis*(uv-0.5)+0.5+movement.xy+movement.zw*frame.time.x);
    let u=basis*du;
    let v=basis*dv;
    let raw=textureSampleGrad(page,repeat_sampler,p*tr.zw,m.indices[k],u*tr.zw,v*tr.zw);
    let primary=m.terrain_tint[k];
    var tint=primary.rgb;
    if m.flags.z!=0u {
        let scale=m.uv_masks.xy;
        let mask=textureSampleGrad(mask_one,repeat_sampler,p*scale,m.layers.z,u*scale,v*scale);
        tint=mix(m.terrain_secondary[k].rgb,tint,mask[k]);
    }
    let info=m.terrain_normal[k];
    var n=vec3f(0.,0.,1.);
    if info.z!=0.0 {
        let sample=textureSampleGrad(bump,repeat_sampler,p*info.xy,u32(info.w),u*info.xy,v*info.xy);
        let ts=decode_normal(sample,u32(info.z));
        n=vec3f(transpose(basis)*ts.xy/length(tr.xy),ts.z);
    }
    return LayerSample(decode_color(raw,primary.a>0.)*vec4f(tint,1.),n);
}

fn modulation(x:f32,mask:f32,softness:f32)->f32{
    let s=max(softness,0.0001);
    return smoothstep(max(0.0,mask-s),min(1.0,mask+s),x);
}

fn albedo(i: Interpolants, m: GpuMaterial, ts: ptr<function,vec3f>) -> vec4f {
    let layer = m.layers.x;
    let du = dpdx(i.uv) * m.uv_main.xy;
    let dv = dpdy(i.uv) * m.uv_main.xy;
    let packed = m.lookups.z != 0u;
    let dx=dpdx(i.uv);
    let dy=dpdy(i.uv);
    if m.flags.x==3u && m.uv_transform[0].z>0.0 {
        let a=terrain_sample(colors,normals,i.uv,dx,dy,m,0u);
        let b=terrain_sample(layer_one,mask_two,i.uv,dx,dy,m,1u);
        let c=terrain_sample(layer_two,fresnel_warp,i.uv,dx,dy,m,2u);
        let d=terrain_sample(layer_three,diffuse_warp,i.uv,dx,dy,m,3u);
        let y=modulation(i.blend.x,b.color.a,i.softness.x);
        let z=min(1.0-y,modulation(i.blend.y,c.color.a,i.softness.y));
        let w=min(1.0-y-z,modulation(i.blend.z,d.color.a,i.softness.z));
        let x=1.0-y-z-w;
        *ts=a.normal*x+b.normal*y+c.normal*z+d.normal*w;
        return vec4f(a.color.rgb*x+b.color.rgb*y+c.color.rgb*z+d.color.rgb*w,1);
    }
    if m.flags.x==4u { return vec4f(1.0); }
    var sample_uv = i.uv;
    var scroll_alpha = 1.0;
    if (m.flags.x == 0u || m.flags.x == 2u) && m.hero.z != 0.0 {
        var scroll_speed = 1.0;
        if m.lookups.x != 0xffffffffu {
            let s = textureSampleGrad(
                fresnel_warp,
                repeat_sampler,
                fract(i.uv) * m.uv_warps.xy,
                m.lookups.x,
                dx * m.uv_warps.xy,
                dy * m.uv_warps.xy,
            );
            scroll_speed = s.g;
            scroll_alpha = s.a;
        }
        sample_uv = i.uv + m.hero.xy * scroll_speed * frame.time.x;
    }
    let uv = fract(sample_uv) * m.uv_main.xy;
    let first = decode_color(textureSampleGrad(colors, repeat_sampler, uv, layer, du, dv), packed);
    if m.flags.x != 3u { return vec4f(first.rgb, first.a * scroll_alpha); }
    return first * i.blend.x
         + decode_color(textureSampleGrad(colors, repeat_sampler, uv, layer + 1u, du, dv), packed) * i.blend.y
         + decode_color(textureSampleGrad(colors, repeat_sampler, uv, layer + 2u, du, dv), packed) * i.blend.z
         + decode_color(textureSampleGrad(colors, repeat_sampler, uv, layer + 3u, du, dv), packed) * i.blend.w;
}

fn coverage(i: Interpolants, m: GpuMaterial, ts:ptr<function,vec3f>) -> vec4f {
    let color = albedo(i, m, ts);
    let alpha = color.a * i.tint.a * m.tint.a;
    return vec4f(color.rgb, alpha);
}

@fragment fn shadow_fragment(i: Interpolants) {
    let m = materials[i.material];
    let slot=slots[i.owner];
    let du=dpdx(i.uv)*m.uv_main.xy;
    let dv=dpdy(i.uv)*m.uv_main.xy;
    if m.secondary_cutoff.w>0.0 {
        let raw=textureSampleGrad(colors,repeat_sampler,fract(i.uv)*m.uv_main.xy,m.layers.x,du,dv);
        if decode_color(raw,m.lookups.z!=0u).a * i.tint.a * m.tint.a < m.secondary_cutoff.w { discard; }
    }
    if slot.response.x == 1.0 && slot.status.a == 1.0 { discard; }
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
    self_illum: f32,
    diffuse: vec3f,
}

fn evaluate(i: Interpolants, m: GpuMaterial, base: vec3f, front: bool, eye: vec3f, terrain:vec3f, reach:f32) -> Surface {
    let du = dpdx(i.uv);
    let dv = dpdy(i.uv);
    var n = normalize(select(-i.normal, i.normal, front));
    var ts=terrain;
    if m.flags.y != 0u && m.flags.x!=4u {
        let raw = textureSampleGrad(normals, repeat_sampler, fract(i.uv) * m.uv_main.zw, m.layers.y, du * m.uv_main.zw, dv * m.uv_main.zw);
        ts=decode_normal(raw,m.flags.y);
    }
    let tangent=i.tangent.xyz - n * dot(n, i.tangent.xyz);
    if any(ts.xy!=vec2f(0.0)) && dot(tangent,tangent)>0.0 {
        let t=normalize(tangent);
        let b=cross(n,t)*i.tangent.w;
        n=normalize(t*ts.x-b*ts.y+n*ts.z);
    }
    var a = vec4f(0.0);
    var b = vec4f(1.0);
    if m.flags.z != 0u && m.flags.x<=2u { a = textureSampleGrad(mask_one, repeat_sampler, fract(i.uv) * m.uv_masks.xy, m.layers.z, du * m.uv_masks.xy, dv * m.uv_masks.xy); }
    if m.flags.w != 0u { b = textureSampleGrad(mask_two, repeat_sampler, fract(i.uv) * m.uv_masks.zw, m.layers.w, du * m.uv_masks.zw, dv * m.uv_masks.zw); }
    var tint = m.tint.rgb * i.tint.rgb;
    var specular = m.specular_exponent.rgb;
    var exponent = m.specular_exponent.w;
    var emission = vec3f(0.0);
    var self_illum = 0.0;
    var rim = m.rim.rgb;
    let nl = dot(n, frame.light.xyz);
    var diffuse = vec3f(select(saturate(nl), nl * 0.5 + 0.5, m.flags.x == 1u));
    if m.flags.x == 1u {
        let paint = base * tint;
        let metal = max(a.b, m.floors.x);
        let nv = saturate(dot(n, eye));
        var fresnel = vec3f(1.0 - nv, 1.0, 1.0);
        if m.lookups.x != 0xffffffffu {
            fresnel = textureSampleLevel(fresnel_warp, clamp_sampler, vec2f(nv, 0.5) * m.uv_warps.xy, m.lookups.x, 0.0).rgb;
        }
        if m.lookups.y != 0xffffffffu {
            let row=select(0.5,select(0.25,0.75,a.g>=0.5),m.hero.z!=0.);
            let incidence=select(nl*reach,nl,m.hero.w!=0.);
            let lookup = vec2f(saturate(incidence * 0.5 + 0.5), row);
            let warp = textureSampleLevel(diffuse_warp, clamp_sampler, lookup * m.uv_warps.zw, m.lookups.y, 0.0).rgb;
            diffuse = mix(diffuse, warp, select(max(a.g,m.factors.x),1.,m.hero.z!=0.));
        }
        specular = mix(paint, specular, b.b) * m.hero.x * max(b.r, m.floors.z) * max(fresnel.b, metal);
        exponent *= max(b.a, m.floors.w);
        rim *= max(b.g,m.hero.y) * max(0.0, n.z) * fresnel.r * (1.0 - metal);
        self_illum = saturate(max(a.a, m.floors.y));
        emission = select(paint, paint * m.emission.rgb, any(m.emission.rgb > vec3f(0.0)));
        tint *= 1.0 - metal;
    } else if m.flags.x == 2u {
        if m.flags.z != 0u { tint = mix(m.secondary_cutoff.rgb, tint, a.g); }
        specular *= b.r;
        if m.flags.w != 0u {
            self_illum = saturate(b.b);
            emission = base * tint;
        }
    }
    return Surface(base * tint, n, specular, max(1.0, exponent), rim, emission, self_illum, diffuse);
}

fn shadow_visibility(world: vec3f) -> f32 {
    let clip = frame.light_camera * vec4f(world, 1.0);
    let p = clip.xyz / clip.w;
    let uv = p.xy * vec2f(0.5, -0.5) + 0.5;
    let inside = all(uv >= vec2f(0.0)) && all(uv <= vec2f(1.0)) && p.z >= 0.0 && p.z <= 1.0;
    if !inside {
        return 1.0;
    }
    let ref_z = max(p.z - 0.001, 0.0);
    let step = 1.0 / vec2f(textureDimensions(shadow));
    let corners = textureSampleCompareLevel(shadow, compare, uv + vec2f(step.x, step.y), ref_z)
        + textureSampleCompareLevel(shadow, compare, uv + vec2f(-step.x, step.y), ref_z)
        + textureSampleCompareLevel(shadow, compare, uv + vec2f(step.x, -step.y), ref_z)
        + textureSampleCompareLevel(shadow, compare, uv + vec2f(-step.x, -step.y), ref_z);
    let edges = textureSampleCompareLevel(shadow, compare, uv + vec2f(step.x, 0.0), ref_z)
        + textureSampleCompareLevel(shadow, compare, uv + vec2f(-step.x, 0.0), ref_z)
        + textureSampleCompareLevel(shadow, compare, uv + vec2f(0.0, -step.y), ref_z)
        + textureSampleCompareLevel(shadow, compare, uv + vec2f(0.0, step.y), ref_z);
    let center = textureSampleCompareLevel(shadow, compare, uv, ref_z);
    return corners * 0.07490636 + edges * 0.1235955 + center * 0.2059925;
}

fn fow_visibility(uv: vec2f) -> f32 {
    let center = textureSampleLevel(sight, clamp_sampler, uv, 0.0).r;
    let step = 1.0 / vec2f(textureDimensions(sight));
    let neighbors = textureSampleLevel(sight, clamp_sampler, uv + vec2f(step.x, 0.0), 0.0).r
        + textureSampleLevel(sight, clamp_sampler, uv - vec2f(step.x, 0.0), 0.0).r
        + textureSampleLevel(sight, clamp_sampler, uv + vec2f(0.0, step.y), 0.0).r
        + textureSampleLevel(sight, clamp_sampler, uv - vec2f(0.0, step.y), 0.0).r;
    let filtered = (center * 4.0 + neighbors) * 0.125;
    return mix(center, filtered, saturate(filtered * 1000.0));
}

// Two half-cycles of the authored world flow. The stock restart stride
// and still-water slope keep successive phase resets out of lockstep.
fn water_normal(world:vec2f,m:GpuMaterial)->vec3f {
    let bounds=(world-frame.fog_bounds.xy)/frame.fog_bounds.zw;
    let flow=textureSampleLevel(colors,clamp_sampler,vec2f(bounds.x,1.-bounds.y)*m.uv_main.xy,m.layers.x,0.).rg*2.-1.;
    let plane=world*vec2f(1.,-1.)*m.water[5].x;
    let uv=plane/m.water[0].x;
    let noise=textureSampleLevel(mask_one,repeat_sampler,plane*m.water[1].x,m.layers.z,0.).g;
    let cycle=frame.time.x*m.water[5].y/(2.*m.water[0].y)+noise*m.water[1].y;
    let phases=cycle+vec2f(0.,0.5);
    let shift=floor(phases)*0.311+vec2f(0.,0.5);
    let slide=flow*m.water[0].z;
    let n0=textureSampleLevel(normals,repeat_sampler,uv+shift.x+slide*fract(phases.x),m.layers.y,0.);
    let n1=textureSampleLevel(normals,repeat_sampler,uv+shift.y+slide*fract(phases.y),m.layers.y,0.);
    let w=pow(max(abs(fract(phases.yx)*2.-1.),vec2f(1e-6)),vec2f(m.water[5].z));
    let slope=(decode_normal(n0,m.flags.y).xy+1.)*w.x+(decode_normal(n1,m.flags.y).xy+1.)*w.y-1.;
    let xy=slope*(dot(flow,flow)+0.1)*m.water[0].w;
    return normalize(vec3f(xy,sqrt(max(0.,1.-dot(xy,xy)))));
}

fn water(i:Interpolants,m:GpuMaterial,v:vec3f)->vec3f {
    let n=water_normal(i.world.xy,m);
    let refraction=m.water[3];
    let reflection=m.water[2];
    let floor_z=textureLoad(bed,vec2i(i.clip.xy),0);
    // Perspective depth is affine in 1/w. Project the view-ray segment
    // onto world Z to get the water column, independent of camera pitch.
    let camera=vec3f(frame.eye.xyz)/65536.;
    let coefficient=(frame.camera*vec4f(camera,1.)).z;
    let inverse_depth=i.clip.w+(floor_z-i.clip.z)/select(-1.,coefficient,coefficient!=0.);
    let column=(camera.z-i.world.z)*(i.clip.w/max(0.000001,inverse_depth)-1.);
    let depth=saturate(column/m.water[4].w);
    let st=i.clip.xy/frame.viewport;
    let bend=n.xy*(70.*16.*depth/max(1.,distance(camera,i.world)));
    let refract_uv=st-bend*refraction.a;
    let pixel=vec2i(clamp(refract_uv*frame.viewport,vec2f(0.),frame.viewport-1.));
    let uv=select(st,refract_uv,textureLoad(bed,pixel,0)>=i.clip.z);
    let src=textureSampleLevel(background,clamp_sampler,uv,0.).rgb;
    let bottom=src*mix(vec3f(1.),refraction.rgb,saturate(depth*3.5));
    let shaded=m.water[7].w>0. && frame.shade.w>0.;
    let fog_light=select(vec3f(1.),mix(frame.sun_exposure.rgb,frame.shade.rgb,m.water[5].w),shaded);
    let body=mix(bottom,m.water[4].rgb*fog_light,depth);
    let f0=m.water[1].z;
    let fresnel=f0+(1.-f0)*pow(max(1.-saturate(dot(n,v)),1e-6),5.);
    let mirror=fresnel*saturate(2.*depth)*saturate((depth-0.05)*20.);
    let sky=select(frame.ambient_fog.rgb,frame.sky.rgb,frame.shade.w>0.)*m.water[7].rgb*select(vec3f(1.),frame.fog.rgb,shaded);
    let glint_dot=saturate(dot(m.water[6].xyz,reflect(v,n)));
    let glint=select(0.0,pow(max(glint_dot,1e-6),m.water[6].w),glint_dot>0.0);
    return body+sky*mirror+reflection.rgb*select(vec3f(1.),frame.specular.rgb,shaded)*glint;
}

struct Pixel {
    @location(0) color:vec4f,
    @location(1) selection:vec4f,
}

fn finish(slot:GpuSlot, color:vec4f, n:vec3f, eye:vec3f, light:vec3f) -> vec4f {
    let mode=u32(slot.response.x);
    if mode==0u || slot.status.w==0.0 {return color;}
    let gray=dot(color.rgb, vec3f(0.2126,0.7152,0.0722));
    let rim=pow(max(1.0-saturate(dot(n,eye)),1e-6),max(1.0,slot.response.w))*slot.response.z;
    let tint=slot.status.rgb;
    var rgb=color.rgb;
    var opacity=1.0;
    switch mode {
        case 1u: {rgb=gray*tint+rim*tint; opacity=slot.response.y;}
        case 2u: {rgb=(color.rgb+rim)*tint; opacity=slot.response.y;}
        case 3u: {rgb=gray*tint;}
        case 4u: {
            let ndoth=saturate(dot(n,normalize(light+eye)));
            let spec=select(0.0,pow(max(ndoth,1e-6),max(1.0,slot.response.w)),ndoth>0.0);
            rgb=(color.rgb+rim)*tint+vec3f(spec*slot.response.z);
        }
        default: {}
    }
    return mix(color,vec4f(rgb,color.a*opacity),slot.status.a);
}

@fragment fn world_fragment(i: Interpolants, @builtin(front_facing) front: bool) -> Pixel {
    let m = materials[i.material];
    var ts=vec3f(0.,0.,1.);
    let base = coverage(i, m, &ts);
    let eye = normalize(vec3f(frame.eye.xyz) / 65536.0 - i.world);

    let uv = (i.world.xy - frame.fog_bounds.xy) / frame.fog_bounds.zw;
    let visibility = fow_visibility(uv);
    let shadow_factor = shadow_visibility(i.world);
    let s=evaluate(i,m,base.rgb,front,eye,ts,shadow_factor);
    var color = s.color;
    if m.flags.x == 4u {color=water(i,m,eye);} else if m.flags.x == 1u {
        let reach=shadow_factor*s.diffuse;
        let direct=frame.sun_exposure.rgb*reach;
        var indirect=frame.ambient_fog.rgb;
        if frame.shade.w>0. {
            indirect=frame.ambient_fog.rgb*saturate(dot(s.normal,frame.ambient_direction.xyz));
        }
        let nl=saturate(dot(s.normal,frame.light.xyz));
        let r_dot_l=saturate(dot(frame.light.xyz,reflect(-eye,s.normal)));
        let spec=nl*pow(max(0.001,r_dot_l),s.exponent);
        let spec_light=frame.sun_exposure.rgb*shadow_factor;
        let lit=s.color*(indirect*m.factors.y+direct)+spec_light*spec*s.specular+s.rim;
        color=mix(lit,s.emission,s.self_illum);
    } else if m.flags.x != 0u {
        let reach=shadow_factor*s.diffuse;
        let direct=frame.sun_exposure.rgb*reach;
        var indirect=frame.ambient_fog.rgb;
        var spec_dir=frame.light.xyz;
        var spec_light=direct;
        if frame.shade.w>0. {
            let hemisphere=mix(frame.ground.rgb,frame.shade.rgb,s.normal.z*0.5+0.5);
            let sky=frame.ambient_fog.rgb*saturate(dot(s.normal,frame.ambient_direction.xyz));
            indirect=sky+hemisphere*(1.-reach);
            spec_dir=frame.specular_direction.xyz;
            spec_light=frame.specular.rgb*shadow_factor;
        }
        let r_dot_l=saturate(dot(spec_dir,reflect(-eye,s.normal)));
        let spec=select(0.0,pow(max(r_dot_l,1e-6),s.exponent),r_dot_l>0.0);
        let lit=s.color*(indirect*m.factors.y+direct)+spec_light*spec*s.specular+s.rim;
        color=mix(lit,s.emission,s.self_illum);
    }
    if base.a < m.secondary_cutoff.w { discard; }
    let is_opaque = m.lookups.w == 1u || m.flags.x == 4u;
    let is_additive = m.lookups.w == 2u;
    // Cutout rejects a sample. Every surviving opaque sample fully covers it.
    var alpha = select(base.a, 1.0, is_opaque);
    if (m.flags.x == 0u || m.flags.x == 2u) && !is_opaque && m.hero.w > 0.0 {
        alpha *= pow(max(abs(dot(s.normal, eye)), 1e-6), m.hero.w);
    }
    let owner=slots[i.owner];
    let pixel=finish(owner,vec4f(color,alpha),s.normal,eye,frame.light.xyz);
    if pixel.a <= 0.0 {discard;}
    // Opaque & water surfaces write un-fogged, un-FoW'd linear HDR so the single post-water
    // `atmosphere` pass applies Height Fog, FoW, and Distance Fog exactly once (zero double-FoW).
    if is_opaque {
        return Pixel(pixel,owner.outline);
    }
    let cam_eye=vec3f(frame.eye.xyz)/65536.;
    var fog_f=0.0;
    if frame.shade.w>0. {
        fog_f=distance_fog_factor(
            cam_eye,
            i.world,
            frame.fog.w,
            frame.veil.w,
            frame.ground.w,
            frame.specular_direction.w,
            frame.sky.w,
        );
    }
    if is_additive {
        let lit=pixel.rgb*visibility*(1.0-fog_f);
        return Pixel(vec4f(lit,pixel.a),owner.outline);
    }
    var lit=pixel.rgb;
    if visibility < 1.0 {
        let lum=dot(pixel.rgb,vec3f(0.3,0.59,0.11));
        let fow_scale=frame.ambient_fog.w;
        let fow_darkness=select(1.0,1.0/max(fow_scale,1e-4),fow_scale>0.0);
        let fow_luma=max(pow(max(lum,1e-6),fow_darkness),0.5);
        let fogged=pixel.rgb*fow_scale+frame.veil.rgb*fow_luma;
        lit=mix(fogged,pixel.rgb,visibility);
    }
    if frame.shade.w>0. {
        lit=mix(lit,frame.fog.rgb,fog_f);
    }
    return Pixel(vec4f(lit,pixel.a),owner.outline);
}
