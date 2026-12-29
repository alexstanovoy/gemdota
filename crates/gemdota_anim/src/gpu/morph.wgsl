// Apply the resulting deltas to the original vertex, then use its original joints.
struct MorphDelta {
    position:vec4i,
    normal:vec4i,
}
@group(0) @binding(0) var<uniform> info:vec4u;
@group(0) @binding(1) var<storage,read> offsets:array<u32>;
@group(0) @binding(2) var<storage,read> weights:array<i32>;
@group(0) @binding(3) var<storage,read_write> deltas:array<MorphDelta>;

fn weighted(offset:u32,weight:i32)->vec4i{
    return vec4i(mul16(i32(offsets[offset]),weight),
        mul16(i32(offsets[offset+1u]),weight),
        mul16(i32(offsets[offset+2u]),weight),0);
}

@compute @workgroup_size(64)
fn morph(@builtin(global_invocation_id) invocation:vec3u){
    let i=invocation.x;
    if i>=info.z || info.w!=1u{return;}
    let vertex=i%info.x;
    let start=(i/info.x)*info.y;
    var result:MorphDelta;
    for(var j=offsets[vertex];j<offsets[vertex+1u];j+=7u){
        let w=weights[start+offsets[j]];
        result.position+=weighted(j+1u,w);
        result.normal+=weighted(j+4u,w);
    }
    deltas[i]=result;
}
