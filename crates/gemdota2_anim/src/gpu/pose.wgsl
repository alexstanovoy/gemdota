// Same shortest-arc Q2.30 nlerp as the CPU pose sampler. Only normalization
// changes in the float path. All authored weights and time stay integer.
struct Pose {
    ts: vec4i,
    q: vec4i,
}

fn dot64(a:vec4i,b:vec4i)->vec2u{
    return add64(add64(signed_product(a.x,b.x),signed_product(a.y,b.y)),
                 add64(signed_product(a.z,b.z),signed_product(a.w,b.w)));
}

fn normalize_part(v:i32,len:u32)->i32{
    let mag = u32(abs(v));
    let n=vec2u(mag<<30u,mag>>2u);
    var q:i32;
    if EXACT{q=i32(division(n,len).x);}else{q=i32(refine(n,len,false));}
    return select(q,-q,v<0);
}

fn unit(q:vec4i)->vec4i{
    let n=dot64(q,q);
    var len:u32;
    if EXACT {len=isqrt64(n);}else{len=refine(n,1u,true);}
    if len==0u { return vec4i(0,0,0,1073741824); }
    return vec4i(normalize_part(q.x,len),normalize_part(q.y,len),
                 normalize_part(q.z,len),normalize_part(q.w,len));
}

fn rotated(a:vec4i,b:vec4i)->i32{
    let p = dot64(a,b);
    return i32((p.x>>30u)|(p.y<<2u));
}

fn compose_rotation(a:vec4i,b:vec4i)->vec4i{
    if all(b==vec4i(0,0,0,1073741824)){return a;}
    return unit(vec4i(
        rotated(vec4i(a.w,-a.z,a.y,a.x),b),
        rotated(vec4i(a.z,a.w,-a.x,a.y),b),
        rotated(vec4i(-a.y,a.x,a.w,a.z),b),
        rotated(vec4i(-a.xyz,a.w),b)));
}

fn interpolate(a:i32,b:i32,w:u32)->i32{
    if b>=a { return a+i32(mul_weight(u32(b)-u32(a),w)); }
    return b+i32(mul_weight(u32(a)-u32(b),65536u-w));
}

fn lerp4(a:vec4i,b:vec4i,w:u32)->vec4i{
    return vec4i(interpolate(a.x,b.x,w),interpolate(a.y,b.y,w),
                 interpolate(a.z,b.z,w),interpolate(a.w,b.w,w));
}

fn nlerp(a:vec4i,b:vec4i,w:u32)->vec4i{
    if w==0u || all(a==b){return a;}
    if w==65536u{return b;}
    let opposite = i32(dot64(a,b).y)<0;
    return unit(lerp4(a,select(b,-b,opposite),w));
}

fn blend(a:Pose,b:Pose,w:u32)->Pose{
    if w==0u{return a;}
    if w==65536u{return b;}
    return Pose(lerp4(a.ts,b.ts,w),nlerp(a.q,b.q,w));
}

fn identity_pose()->Pose{return Pose(vec4i(0,0,0,65536),vec4i(0,0,0,1073741824));}

fn add_sat(a:i32,b:i32)->i32{
    let sum=a+b;
    if ((a^sum)&(b^sum))<0 { return select(2147483647,bitcast<i32>(0x80000000u),a<0); }
    return sum;
}

fn additive(base:Pose,delta:Pose,w:u32)->Pose{
    let v=blend(identity_pose(),delta,w);
    return Pose(vec4i(add_sat(base.ts.x,v.ts.x),add_sat(base.ts.y,v.ts.y),add_sat(base.ts.z,v.ts.z),
        add_sat(base.ts.w,add_sat(v.ts.w,-65536))),compose_rotation(base.q,v.q));
}

fn load4(at:u32)->vec4i{
    return vec4i(i32(data[at]),i32(data[at+1u]),i32(data[at+2u]),i32(data[at+3u]));
}

// Return offsets of both key values and the exact Q16.16 interpolation weight.
fn bracket(first:u32,count:u32,stride:u32,time:u32)->vec3u{
    let last=first+(count-1u)*stride;
    if time<=data[first]{return vec3u(first+1u,first+1u,0u);}
    if time>=data[last]{return vec3u(last+1u,last+1u,0u);}
    var low=0u;
    var high=count-1u;
    while high-low>1u{
        let mid=(high+low)/2u;
        if data[first+mid*stride]<time{low=mid;}else{high=mid;}
    }
    let a=first+low*stride;
    let b=first+high*stride;
    return vec3u(a+1u,b+1u,ratio(time-data[a],data[b]-data[a]));
}

fn fetch(clip:u32,joint:u32,stamp:vec4u,rest:Pose)->Pose{
    let length=data[clip];
    let time=select(add64(product(stamp.x,length),vec2u(0x80000000u,0u)).y,length,stamp.y!=0u);
    let k=clip+1u+joint*6u;
    var result=rest;
    if data[k+1u]!=0u{
        let p=bracket(data[k],data[k+1u],4u,time);
        for(var i=0u;i<3u;i++){result.ts[i]=interpolate(i32(data[p.x+i]),i32(data[p.y+i]),p.z);}
    }
    if data[k+3u]!=0u{
        let r=bracket(data[k+2u],data[k+3u],5u,time);
        result.q=nlerp(load4(r.x),load4(r.y),r.z);
    }
    if data[k+5u]!=0u{
        let s=bracket(data[k+4u],data[k+5u],2u,time);
        result.ts.w=interpolate(i32(data[s.x]),i32(data[s.y]),s.z);
    }
    return result;
}

// A WORLD operation temporarily reuses the actor's disjoint palette slice. Each
// lane follows the same root-to-parent order as CPU forward kinematics.
fn world_blend_solve(rig:u32, dest:u32, joint:u32, a:Pose, b:Pose, weight:u32)->Pose{
    let bind=rig+22u*joint;
    let first=data[bind+20u];
    let count=data[bind+21u];
    var original=identity_pose().q;
    var desired=original;
    var solved=original;
    for(var k=0u;k<count;k++){
        let row=palette[dest+data[first+k]];
        original=compose_rotation(original,row.x);
        desired=compose_rotation(desired,row.y);
        if row.z.x==0{
            solved=compose_rotation(solved,row.x);
        }else{
            solved=nlerp(original,desired,u32(row.z.x));
        }
    }
    let absolute=nlerp(compose_rotation(original,a.q),compose_rotation(desired,b.q),weight);
    return Pose(lerp4(a.ts,b.ts,weight),compose_rotation(vec4i(-solved.xyz,solved.w),absolute));
}

fn eval_op(op:u32, dst_pose:Pose, src_pose:Pose, joint:u32, stamp:vec4u, arg:u32, mode:u32)->Pose{
    if op==0u{
        return src_pose;
    }else if op==1u{
        return blend(dst_pose,fetch(arg,joint,stamp,src_pose),mode);
    }else if op==2u{
        var weight=stamp.z;
        if arg!=0u{weight=mul_weight(weight,data[arg+joint]);}
        if weight==0u{return dst_pose;}
        if mode==0u{return blend(dst_pose,src_pose,weight);}
        return additive(dst_pose,src_pose,weight);
    }else{
        let weight=select(select(stamp.z,stamp.w,arg==1u),mode,arg==2u);
        return blend(dst_pose,src_pose,weight);
    }
}

fn evaluate(first:u32,count:u32,rig:u32,dest:u32,lane:u32,bones:u32)->array<Pose,2>{
    let bind0=rig+min(lane,bones-1u)*22u;
    var regs0:array<Pose,12>;
    regs0[0]=Pose(load4(bind0),load4(bind0+4u));
    regs0[1]=regs0[0];
    regs0[2]=identity_pose();

    let wide=bones>256u;
    let lane1=lane+256u;
    var regs1:array<Pose,12>;
    if wide{
        let bind1=rig+min(lane1,bones-1u)*22u;
        regs1[0]=Pose(load4(bind1),load4(bind1+4u));
        regs1[1]=regs1[0];
        regs1[2]=identity_pose();
    }

    for(var i=0u;i<count;i++){
        let address=first+i*4u;
        let instruction=state[address];
        let op=instruction&255u;
        let dst=(instruction>>8u)&255u;
        let src=(instruction>>16u)&255u;
        let stamp=stamps[instruction>>24u];
        let arg=state[address+1u];
        let mode=state[address+2u];
        if op==4u{
            var w0=stamp.z;
            if lane<bones{
                if arg!=0u{w0=mul_weight(w0,data[arg+lane]);}
                palette[dest+lane]=Bone(regs0[dst].q,regs0[src].q,vec4i(i32(w0),0,0,0));
            }
            var w1=stamp.z;
            if wide && lane1<bones{
                if arg!=0u{w1=mul_weight(w1,data[arg+lane1]);}
                palette[dest+lane1]=Bone(regs1[dst].q,regs1[src].q,vec4i(i32(w1),0,0,0));
            }
            storageBarrier();
            if lane<bones && w0!=0u{
                regs0[dst]=world_blend_solve(rig,dest,lane,regs0[dst],regs0[src],w0);
            }
            if wide && lane1<bones && w1!=0u{
                regs1[dst]=world_blend_solve(rig,dest,lane1,regs1[dst],regs1[src],w1);
            }
            storageBarrier();
        }else{
            if lane<bones{
                regs0[dst]=eval_op(op,regs0[dst],regs0[src],lane,stamp,arg,mode);
            }
            if wide && lane1<bones{
                regs1[dst]=eval_op(op,regs1[dst],regs1[src],lane1,stamp,arg,mode);
            }
        }
    }
    return array<Pose,2>(regs0[0],regs1[0]);
}
