// All addresses are u32 words. Output is render::Bone (three Q16.16 rows).
struct Bone {
    x:vec4i,
    y:vec4i,
    z:vec4i,
}
@group(0) @binding(0) var<uniform> sample_time:vec4u;
@group(0) @binding(1) var<storage,read> data:array<u32>;
@group(0) @binding(2) var<storage,read> state:array<u32>;
@group(0) @binding(3) var<storage,read_write> palette:array<Bone>;

fn component(a:i32,b:i32,c:i32,d:i32)->i32{
    return i32(add64(signed_product(a,b),signed_product(c,d)).y)>>11u;
}

fn local_matrix(p:Pose)->Bone{
    let x=p.q.x; let y=p.q.y; let z=p.q.z; let w=p.q.w; let s=p.ts.w;
    return Bone(
        vec4i(mul16(65536-component(y,y,z,z),s),mul16(component(x,y,-z,w),s),mul16(component(x,z,y,w),s),p.ts.x),
        vec4i(mul16(component(x,y,z,w),s),mul16(65536-component(x,x,z,z),s),mul16(component(y,z,-x,w),s),p.ts.y),
        vec4i(mul16(component(x,z,-y,w),s),mul16(component(y,z,x,w),s),mul16(65536-component(x,x,y,y),s),p.ts.z));
}

fn vector_mul(a:i32,b:vec4i)->vec4i{
    return vec4i(mul16(a,b.x),mul16(a,b.y),mul16(a,b.z),mul16(a,b.w));
}
fn transform_row(row:vec4i,b:Bone)->vec4i{
    return vector_mul(row.x,b.x)+vector_mul(row.y,b.y)+vector_mul(row.z,b.z)+vec4i(0,0,0,row.w);
}
fn compose(a:Bone,b:Bone)->Bone{
    return Bone(transform_row(a.x,b),transform_row(a.y,b),transform_row(a.z,b));
}

fn solve_bone(rig:u32,dest:u32,i:u32)->Bone{
    let bind=rig+22u*i;
    let start=data[bind+20u];
    let n=data[bind+21u];
    var world=palette[dest+i];
    if n>0u {
        world=palette[dest+data[start]];
        for(var k=1u;k<n;k++){world=compose(world,palette[dest+data[start+k]]);}
        world=compose(world,palette[dest+i]);
    }
    let inverse=Bone(load4(bind+8u),load4(bind+12u),load4(bind+16u));
    return compose(world,inverse);
}

@compute @workgroup_size(256)
fn animate(@builtin(workgroup_id) group:vec3u,@builtin(local_invocation_index) lane:u32){
    if group.x>=sample_time.z || sample_time.w!=1u {return;}
    let base=state[group.x];
    let rig=state[base];
    let count=state[base+1u];
    let dest=state[base+2u];
    let clocks=state[base+3u];
    let ops=state[base+4u];
    let first=clock_at(base,clocks);
    if lane==0u {prepare(base,clocks,first+ops*4u);}
    workgroupBarrier();
    let poses=evaluate(first,ops,rig,dest,lane,count);
    let wide=count>256u;
    let lane1=lane+256u;
    if lane<count{
        palette[dest+lane]=local_matrix(poses[0]);
    }
    if wide && lane1<count{
        palette[dest+lane1]=local_matrix(poses[1]);
    }
    storageBarrier();
    var out0=Bone(vec4i(0),vec4i(0),vec4i(0));
    if lane<count{
        out0=solve_bone(rig,dest,lane);
    }
    var out1=Bone(vec4i(0),vec4i(0),vec4i(0));
    if wide && lane1<count{
        out1=solve_bone(rig,dest,lane1);
    }
    storageBarrier();
    if lane<count{
        palette[dest+lane]=out0;
    }
    if wide && lane1<count{
        palette[dest+lane1]=out1;
    }
}
