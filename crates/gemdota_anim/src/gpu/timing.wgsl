// Each stamp contains cycle bits, terminal flag, layer weight and transition share.
var<workgroup> stamps: array<vec4u,128>;

fn clock_at(base: u32, index: u32) -> u32 {
    return base + 8u + index * 16u;
}

fn stamp_arm(c: u32, now: vec2u) -> vec4u {
    let flags = state[c];
    let anchor = vec2u(state[c+1u],state[c+2u]);
    let offset = vec2u(state[c+3u],state[c+4u]);
    let advance = scaled_time(sub64(now,anchor), state[c+5u],state[c+6u]);
    let age = add64(offset,advance);
    let elapsed = vec2u(shr16(age),age.y>>16u);
    let duration = state[c+7u];
    let looping = (flags & 2u) != 0u;
    let done = !looping && !less(elapsed,vec2u(duration,0u));
    var time = duration;
    var cycle = 0u;
    if !done && duration != 0u {
        time = division(vec2u(elapsed.x,elapsed.y%duration),duration).y;
        cycle = division(vec2u(age.x<<16u,time), duration).x;
    }
    let since = sub64(now,vec2u(state[c+8u],state[c+9u]));
    let fade = select(65536u,ratio(since.x,state[c+10u]),since.y==0u);
    let first = state[c+11u];
    var weight = select(mul_weight(first,65536u-fade),65536u-mul_weight(65536u-first,65536u-fade),state[c+12u]!=0u);
    if !looping && (flags & 4u) != 0u && duration != 0u {
        weight = select(min(weight,ratio(duration-time,state[c+13u])),0u,done);
    }
    return vec4u(cycle,select(0u,1u,done),weight,time);
}

fn stamp_child(c: u32) -> vec4u {
    let parent = stamps[state[c+1u]];
    let weight = select(parent.z,65536u,state[c+2u]!=0u);
    let a = state[c+4u];
    let b = state[c+5u];
    let tail = state[c+6u];
    let d = state[c+7u];
    if a == d { return vec4u(parent.xy,mul_weight(weight,state[c+3u]),0u); }
    let high = select(parent.x>>16u,65536u,parent.y!=0u);
    let low = parent.x & 65535u;
    if high<a || high>d || (high==d && low!=0u) { return vec4u(0u); }
    let offset = parent.x - (a<<16u);
    var envelope = 65536u;
    if high<b { envelope = offset/(b-a); }
    else if high>tail || (high==tail && low!=0u) { envelope = ((d<<16u)-parent.x)/(d-tail); }
    let end = high==d && low==0u;
    let cycle = division(vec2u(0u,select(offset,0u,end)),(d-a)<<16u).x;
    return vec4u(cycle,select(0u,1u,end),mul_weight(weight,envelope),0u);
}

fn prepare(base: u32, count: u32, suppress_start: u32) {
    var now = sample_time.xy;
    if state[base+5u]!=0u { now = vec2u(state[base+6u],state[base+7u]); }
    var suppress = false;
    for(var i=0u;i<count;i++){
        let c = clock_at(base,i);
        if (state[c]&1u)==0u {continue;}
        let stamp = stamp_arm(c,now);
        stamps[i] = stamp;
        var muted = false;
        for(var j=0u;j<state[c+15u];j++){
            let entry = suppress_start+2u*(state[c+14u]+j);
            if state[entry]<=stamp.w { muted = state[entry+1u]!=0u; }
        }
        suppress = suppress || muted;
    }
    for(var i=0u;i<count;i++){
        let c = clock_at(base,i);
        if state[c]==16u {
            stamps[i] = stamp_child(c);
        }else if state[c]==0u {
            let end = i+1u+state[c+1u];
            var total = 0u;
            var visible = 0u;
            for(var j=i+1u;j<end;j++){
                let skip = suppress && ((state[clock_at(base,j)]&8u)!=0u);
                let w = select(stamps[j].z,0u,skip);
                total += w;
                if w!=0u { visible++; }
                stamps[j].z = w;
                stamps[j].w = select(0u,ratio(w,total),w!=0u);
            }
            if visible>1u {
                for(var j=i+1u;j<end;j++){ stamps[j].z=65536u; }
            }
            stamps[i].z = select(select(0u,65536u,visible==1u),min(total,65536u),visible>1u);
        }
    }
}
