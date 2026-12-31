// Particle is the existing eight-row render ABI. Each invocation owns one
// output row. No atomic allocation, reductions or dependence on workgroup order.
struct Particle {
    lineage:vec4<u32>,
    position:vec3<f32>, radius:f32,
    previous:vec3<f32>, length:f32,
    velocity:vec3<f32>, age:f32,
    color:vec3<f32>, alpha:f32,
    normal:vec3<f32>, alpha2:f32,
    roll:f32, speed:f32, yaw:f32, pitch:f32,
    sequence:vec2<u32>, lifetime:f32, unused:f32,
}
struct Work {
    source:u32, first:u32, count:u32, total:u32,
    color:vec3<f32>, radius:f32,
    alpha:f32, alpha2:f32, pad:vec2<u32>,
}
struct Command {
    kind:u32, a:f32, b:f32, c:f32, d:f32, e:f32, f:f32, g:f32,
}
@group(0) @binding(0) var<storage,read> previous:array<Particle>;
@group(0) @binding(1) var<storage,read> seeds:array<Particle>;
@group(0) @binding(2) var<storage,read> work:array<Work>;
@group(0) @binding(3) var<storage,read> commands:array<Command>;
@group(0) @binding(4) var<storage,read_write> output:array<Particle>;

@group(0) @binding(5) var<storage,read_write> raw_alpha:array<f32>;
override exact:bool=false;

// A shader compiler may contract a*b+c even when the Rust reference rounded
// after a*b. In exact mode multiply the two 24-bit significands in integer
// halves and round once, ties to even. Addition cannot fuse across this step.
fn product(a:f32,b:f32)->f32 {
    if !exact {return a*b;}
    let x=bitcast<u32>(a);
    let y=bitcast<u32>(b);
    let sign=(x^y)&0x80000000u;
    let ex=(x>>23u)&255u;
    let ey=(y>>23u)&255u;
    if ex==255u || ey==255u {return a*b;}
    if (x&0x7fffffffu)==0u || (y&0x7fffffffu)==0u {return bitcast<f32>(sign);}
    let mx=x&0x7fffffu;
    let my=y&0x7fffffu;
    let sx=select(0u,countLeadingZeros(mx)-8u,ex==0u);
    let sy=select(0u,countLeadingZeros(my)-8u,ey==0u);
    let u=(mx<<sx)|0x800000u;
    let v=(my<<sy)|0x800000u;
    let middle=(u>>16u)*(v&65535u)+(v>>16u)*(u&65535u);
    let base=(u&65535u)*(v&65535u);
    let low=base+(middle<<16u);
    let high=(u>>16u)*(v>>16u)+(middle>>16u)+u32(low<base);
    let carry=high>>15u;
    let exponent=i32(max(ex,1u)+max(ey,1u)+carry)-127-i32(sx+sy);
    if exponent>=255 {return bitcast<f32>(sign|0x7f800000u);}
    if exponent < -23 {return bitcast<f32>(sign);}
    let shift=23u+carry+u32(max(0,1-exponent));
    var kept:u32;
    var guard:u32;
    var sticky:u32;
    if shift<32u {
        kept=(low>>shift)|(high<<(32u-shift));
        guard=(low>>(shift-1u))&1u;
        sticky=low&((1u<<(shift-1u))-1u);
    } else if shift==32u {
        kept=high;
        guard=low>>31u;
        sticky=low&0x7fffffffu;
    } else {
        kept=high>>(shift-32u);
        guard=(high>>(shift-33u))&1u;
        sticky=low|(high&((1u<<(shift-33u))-1u));
    }
    let rounded=kept+(guard&u32((sticky|(kept&1u))!=0u));
    return bitcast<f32>(sign|((u32(max(0,exponent-1))<<23u)+rounded));
}

// Keep additions ordered as well. An expression like (x + dx) - x in a
// control-point lock must preserve the rounding of the intermediate sum.
fn shifted(m:u32,n:u32)->u32{
    if n==0u{return m;}
    if n>=32u{return u32(m!=0u);}
    return (m>>n)|u32((m<<(32u-n))!=0u);
}
fn add(a:f32,b:f32)->f32{
    if !exact{return a+b;}
    let x=bitcast<u32>(a);
    let y=bitcast<u32>(b);
    let ax=x&0x7fffffffu;
    let ay=y&0x7fffffffu;
    let hi=max(ax,ay);
    let lo=min(ax,ay);
    if hi>=0x7f800000u{return a+b;}
    if hi==0u{return bitcast<f32>(x&y);}
    let negative=select(y,x,ax>=ay)&0x80000000u;
    let e=max(1u,hi>>23u);
    let lhs=select(hi,(hi&0x7fffffu)|0x800000u,hi>=0x800000u)<<3u;
    let rhs=shifted(select(lo,(lo&0x7fffffu)|0x800000u,lo>=0x800000u)<<3u,e-max(1u,lo>>23u));
    var m=select(lhs+rhs,lhs-rhs,(x^y)>=0x80000000u);
    if m==0u{return 0.;}
    var exponent=e;
    if m>=0x8000000u{
        m=shifted(m,1u);
        exponent+=1u;
    }else{
        let places=min(countLeadingZeros(m)-5u,e-1u);
        m=m<<places;
        exponent-=places;
    }
    if exponent>=255u{return bitcast<f32>(negative|0x7f800000u);}
    let rounded=(m>>3u)+u32((m&7u)>4u || (m&15u)==12u);
    return bitcast<f32>(negative|(((exponent-1u)<<23u)+rounded));
}
fn add3(a:vec3<f32>,b:vec3<f32>)->vec3<f32>{
    return vec3(add(a.x,b.x),add(a.y,b.y),add(a.z,b.z));
}
fn scale(a:vec3<f32>,k:f32)->vec3<f32>{
    return vec3(product(a.x,k),product(a.y,k),product(a.z,k));
}
fn interpolate(a:f32,b:f32,t:f32)->f32{
    if t==0. {return a;}
    if t==1. {return b;}
    return add(a,product(add(b,-a),t));
}
fn interpolate3(a:vec3<f32>,b:vec3<f32>,t:f32)->vec3<f32>{
    if t==0. {return a;}
    if t==1. {return b;}
    return add3(a,scale(add3(b,-a),t));
}
fn smooth_weight(t:f32)->f32{return product(product(t,t),3.-product(2.,t));}

// Integer division and digit-by-digit square root keep driver-specific
// reciprocal and inverse-square-root estimates out of the exact path.
fn divide(a:f32,b:f32)->f32 {
    if !exact || a==0. || b==0. {return a/b;}
    let x=bitcast<u32>(a);
    let y=bitcast<u32>(b);
    let sign=(x^y)&0x80000000u;
    let ex=(x>>23u)&255u;
    let ey=(y>>23u)&255u;
    if ex==255u || ey==255u {return a/b;}
    let mx=x&0x7fffffu;
    let my=y&0x7fffffu;
    let sx=select(0u,countLeadingZeros(mx)-8u,ex==0u);
    let sy=select(0u,countLeadingZeros(my)-8u,ey==0u);
    var num=(mx<<sx)|0x800000u;
    let den=(my<<sy)|0x800000u;
    var e=i32(max(ex,1u)+sy)-i32(max(ey,1u)+sx)+127;
    if num<den {num=num<<1u;e-=1;}
    if e>=255 {return bitcast<f32>(sign|0x7f800000u);}
    if e < -23 {return bitcast<f32>(sign);}
    var q=0u;
    let digits=u32(min(24,23+e));
    for(var k=0u;k<digits;k++){
        q=(q<<1u)|u32(num>=den);
        if num>=den {num-=den;}
        num=num<<1u;
    }
    q+=u32(num>den || (num==den && (q&1u)==1u));
    return bitcast<f32>(sign|((u32(max(0,e-1))<<23u)+q));
}

fn root(a:f32)->f32 {
    if !exact || a<=0. {return sqrt(a);}
    let x=bitcast<u32>(a);
    let exponent=x>>23u;
    if exponent==255u {return a;}
    let m=x&0x7fffffu;
    let shift=select(0u,countLeadingZeros(m)-8u,exponent==0u);
    let mantissa=(m<<shift)|0x800000u;
    let e=i32(max(1u,exponent))-i32(shift)-127;
    let places=23u+u32(e&1);
    var hi=mantissa>>(32u-places);
    var lo=mantissa<<places;
    var rem=0u;
    var q=0u;
    for(var k=0u;k<24u;k++){
        rem=(rem<<2u)|(hi>>14u);
        hi=((hi<<2u)|(lo>>30u))&65535u;
        lo=lo<<2u;
        let trial=(q<<2u)|1u;
        q=(q<<1u)|u32(rem>=trial);
        if rem>=trial {rem-=trial;}
    }
    return bitcast<f32>((u32((e>>1u)+126)<<23u)+q+u32(rem>q));
}

fn mul3(a:vec3<f32>,b:vec3<f32>)->vec3<f32>{
    return vec3(product(a.x,b.x),product(a.y,b.y),product(a.z,b.z));
}
fn squared(a:vec3<f32>)->f32{
    let v=mul3(a,a);
    return add(add(v.x,v.y),v.z);
}
fn cross3(a:vec3<f32>,b:vec3<f32>)->vec3<f32>{
    return add3(mul3(a.yzx,b.zxy),-mul3(a.zxy,b.yzx));
}
fn normalized(v:vec3<f32>)->vec3<f32>{
    let d=root(squared(v));
    if d>0. {return scale(v,divide(1.,d));}
    return vec3(0.);
}
// No further from `middle` than `most`, and `share` of what is left of the way.
fn held(middle:vec3<f32>,place:vec3<f32>,most:f32,share:f32)->vec3<f32>{
    var delta=add3(place,-middle);
    let sq=squared(delta);
    if sq>product(most,most){
        let d=root(sq);
        delta=scale(vec3(divide(delta.x,d),divide(delta.y,d),divide(delta.z,d)),most);
    }
    return add3(middle,scale(delta,share));
}
fn rotation(v:vec3<f32>,w:f32,r:vec3<f32>)->vec3<f32>{
    let c=scale(cross3(v,r),2.);
    return add3(add3(r,scale(c,w)),cross3(v,c));
}
fn facing(y:f32,x:f32)->f32{
    if !exact {return atan2(y,x);}
    let u=abs(x);
    let v=abs(y);
    let r=divide(min(u,v),max(u,v));
    let reduce=r>0.41421357;
    var t=r;
    if reduce {t=divide(add(r,-1.),add(r,1.));}
    let z=-product(t,t);
    var c=array<f32,10>(1.,1./3.,1./5.,1./7.,1./9.,1./11.,1./13.,1./15.,1./17.,1./19.);
    var acc=c[9];
    for(var i=8;i>=0;i--){acc=add(c[i],product(acc,z));}
    var angle=product(t,acc);
    if reduce {angle=add(angle,0.7853981633974483);}
    if v>u {angle=add(1.5707963267948966,-angle);}
    if x<0. {angle=add(3.141592653589793,-angle);}
    return select(angle,-angle,(bitcast<u32>(y)>>31u)==1u);
}
fn turned(pos:vec3<f32>,pivot:Command,v:vec3<f32>,w:f32)->vec3<f32>{
    let center=vec3(pivot.a,pivot.b,pivot.c);
    let r=add3(pos,-center);
    let rotated=rotation(v,w,r);
    return interpolate3(pos,add3(center,rotated),pivot.d);
}

// SplitMix64 on pairs of unsigned words, low word first. This is the
// same signed-cell trilinear field as the host force, including negative cells.
fn mul64(a:vec2<u32>,b:vec2<u32>)->vec2<u32>{
    let l=a.x&65535u;
    let h=a.x>>16u;
    let p=b.x&65535u;
    let q=b.x>>16u;
    let cross0=((l*p)>>16u)+h*p;
    let cross1=(cross0&65535u)+l*q;
    let upper=h*q+(cross0>>16u)+(cross1>>16u);
    return vec2(a.x*b.x,upper+a.y*b.x+a.x*b.y);
}
fn scramble(a:vec2<u32>,n:u32)->vec2<u32>{
    return a^vec2((a.x>>n)|(a.y<<(32u-n)),a.y>>n);
}
fn mixed(a:vec2<u32>)->vec2<u32>{
    let b=mul64(scramble(a,30u),vec2(0x1ce4e5b9u,0xbf58476du));
    let c=mul64(scramble(b,27u),vec2(0x133111ebu,0x94d049bbu));
    return scramble(c,31u);
}
fn scalar_noise(seed:vec2<u32>,p:vec4<f32>)->f32{
    let base=floor(p);
    var samples:array<f32,16>;
    for(var i=0u;i<16u;i++){
        var key=seed;
        for(var k=0u;k<4u;k++){
            let n=i32(base[k])+i32((i>>k)&1u);
            let cell=vec2(bitcast<u32>(n),select(0u,0xffffffffu,n<0));
            key=mixed(key^mul64(cell,vec2(0x7f4a7c15u,0x9e3779b9u)));
        }
        samples[i]=f32(key.y>>8u)*(1./16777216.);
    }
    for(var width=8u;width>0u;width=width>>1u){
        let axis=31u-countLeadingZeros(width);
        let weight=smooth_weight(add(p[axis],-base[axis]));
        for(var j=0u;j<width;j++){
            samples[j]=interpolate(samples[j],samples[j+width],weight);
        }
    }
    return samples[0];
}
fn lattice(seed:vec2<u32>,cell:vec3<f32>)->vec3<f32>{
    var key=seed;
    var sample=vec3<f32>(0.);
    for(var n=0u;n<3u;n++){
        key=mixed(key^vec2(bitcast<u32>(i32(cell[n])),select(0u,0xffffffffu,cell[n]<0.)));
    }
    for(var n=0u;n<3u;n++){
        let lo=key.x+0x7f4a7c15u;
        key=vec2(lo,key.y+0x9e3779b9u+u32(lo<key.x));
        sample[n]=f32(mixed(key).y>>8u)*(1./8388608.)-1.;
    }
    return sample;
}
fn turbulence(seed:vec2<u32>,p:vec3<f32>)->vec3<f32>{
    let cell=floor(p);
    let u=add3(p,-cell);
    let s=vec3(smooth_weight(u.x),smooth_weight(u.y),smooth_weight(u.z));
    var result=vec3<f32>(0.);
    for(var i=0u;i<8u;i++){
        let corner=vec3(f32(i&1u),f32((i>>1u)&1u),f32(i>>2u));
        let w=add3(vec3(1.),-abs(add3(corner,-s)));
        result=add3(result,scale(lattice(seed,cell+corner),product(product(w.x,w.y),w.z)));
    }
    return result;
}

fn noise_channel(h:u32,salt:u32)->u32{
    var bits=h^salt;
    bits=(bits^(bits>>16u))*0x7feb352du;
    bits=(bits^(bits>>15u))*0x846ca68bu;
    return (bits^(bits>>16u))>>16u;
}

fn noise(seed:u32,p:vec4<f32>)->vec3<f32>{
    let base=floor(p);
    let cell=bitcast<vec4<u32>>(vec4<i32>(base));
    let t=vec4<u32>((p-base)*65536.);
    var samples:array<vec3<u32>,16>;
    for(var i=0u;i<16u;i++){
        var h=seed;
        for(var k=0u;k<4u;k++){
            h=(h^(cell[k]+((i>>k)&1u)))*0x01000193u;
        }
        samples[i]=vec3(noise_channel(h,1u),noise_channel(h,2u),noise_channel(h,3u));
    }
    for(var width=8u;width>0u;width=width>>1u){
        let w=t[31u-countLeadingZeros(width)];
        let sq=(w*w)>>16u;
        let weight=select(3u*sq-2u*((sq*w)>>16u),65536u,w==65536u);
        for(var i=0u;i<width;i++){
            samples[i]=(samples[i]*(65536u-weight)+samples[i+width]*weight)>>vec3<u32>(16u);
        }
    }
    return vec3<f32>(samples[0])*(1./65536.);
}

// The numbers that the host knows them by. The alpha before its fade is kept beside the particle.
fn scalar_of(p:Particle,unfaded:f32,channel:u32)->f32{
    switch channel {
        case 1u:{return p.roll;}
        case 2u:{return p.speed;}
        case 3u:{return p.yaw;}
        case 4u:{return p.pitch;}
        case 5u:{return p.alpha2;}
        case 6u:{return p.length;}
        case 8u:{return unfaded;}
        default:{return p.radius;}
    }
}

fn with_scalar(before:Particle,channel:u32,value:f32)->Particle{
    var p=before;
    switch channel{
        case 0u:{p.radius=max(value,0.);}
        case 1u:{p.roll=value;}
        case 2u:{p.speed=value;}
        case 3u:{p.yaw=value;}
        case 4u:{p.pitch=value;}
        case 5u:{p.alpha2=clamp(value,0.,1.);}
        case 6u:{p.length=max(value,0.);}
        default:{}
    }
    return p;
}

fn vector_of(p:Particle,channel:u32)->vec3<f32>{
    switch channel {
        case 1u:{return p.previous;}
        case 2u:{return p.color;}
        case 3u:{return p.normal;}
        default:{return p.position;}
    }
}

@compute @workgroup_size(64)
fn evaluate(@builtin(global_invocation_id) invocation:vec3<u32>){
    let i=invocation.x;
    if i>=(work[0].total&0x7fffffffu) {return;}
    let capacity=arrayLength(&raw_alpha)/2u;
    let raw_in=(work[0].total>>31u)*capacity;
    let link=work[i];
    var p:Particle;
    if (link.source&0x80000000u)!=0u{p=seeds[link.source&0x7fffffffu];}
    else {p=previous[link.source];}
    var unfaded=link.alpha;
    if (link.source&0x80000000u)==0u {unfaded=raw_alpha[raw_in+link.source];}
    if link.pad.y!=0u {
        if link.pad.y==2u {p.previous=p.position;}
        p.age=bitcast<f32>(link.pad.x);
        p.alpha=unfaded;
    }
    var saved_pos:vec3<f32>;
    var saved_vel:vec3<f32>;
    var fade=1.;
    for(var n=0u;n<link.count;n++){
        let op=commands[link.first+n];
        let xyz=vec3(op.a,op.b,op.c);
        switch (op.kind&255u) {
            case 0u:{
                if op.b!=0.{p.previous=p.position;}
                p.age=op.a;
                p.alpha=unfaded;
                fade=1.;
            }
            case 1u:{p.velocity=add3(p.velocity,scale(xyz,op.d));}
            case 2u:{
                p.velocity=scale(add3(p.velocity,scale(xyz,op.d)),op.e);
                p.position=add3(p.position,scale(p.velocity,op.d));
            }
            case 3u:{p.roll=add(p.roll,product(product(p.speed,op.a),op.b));}
            case 4u:{
                let angle=product(product(op.a,op.b),op.c);
                if op.d!=0.{p.yaw=add(p.yaw,angle);} else {p.roll=add(p.roll,angle);}
            }
            case 5u:{
                let t=select(op.a,smooth_weight(op.a),op.b!=0.);
                fade=product(fade,select(t,1.-t,op.c!=0.));
                p.alpha=product(unfaded,fade);
            }
            case 6u:{
                let enter=interpolate(op.c,1.,smooth_weight(op.a));
                let leave=interpolate(1.,op.d,smooth_weight(op.b));
                fade=product(fade,product(enter,leave));
                p.alpha=product(unfaded,fade);
            }
            case 7u:{
                let t=smooth_weight(op.a);
                p.alpha2=product(link.alpha2,select(t,1.-t,op.b!=0.));
            }
            case 8u:{
                let t=select(op.c,smooth_weight(op.c),op.d!=0.);
                p.radius=max(0.,product(link.radius,interpolate(op.a,op.b,t)));
            }
            case 9u:{
                let t=select(op.d,smooth_weight(op.d),op.e!=0.);
                p.color=interpolate3(p.color,interpolate3(link.color,xyz,t),op.f);
            }
            case 10u:{p.position=xyz;}
            case 11u:{
                var displacement=xyz;
                if op.f!=0.{
                    let cp=commands[link.first+n-1u];
                    let d=root(squared(add3(add3(p.position,xyz),-vec3(cp.a,cp.b,cp.c))));
                    let t=min(divide(d,cp.d),1.);
                    var bias=0.;
                    if cp.e>=1. {bias=1.;}
                    if cp.e>0. && cp.e<1. {
                        let k=add(divide(1.,cp.e),-2.);
                        bias=divide(t,add(product(add(1.,-t),k),1.));
                    }
                    displacement=scale(xyz,add(1.,-bias));
                }
                p.position=interpolate3(p.position,add3(p.position,displacement),op.d);
                p.previous=interpolate3(p.previous,add3(p.previous,displacement),op.e);
            }
            case 12u:{} // two-command vector-noise record
            case 13u:{
                let range=commands[link.first+n-1u];
                let seed=u32(op.a)|(u32(op.b)<<16u);
                let weight=noise(seed,vec4(scale(p.position,range.g),op.c));
                let lo=vec3(range.a,range.b,range.c);
                let delta=vec3(range.d,range.e,range.f)-lo;
                let sample=add3(lo,vec3(product(delta.x,weight.x),product(delta.y,weight.y),product(delta.z,weight.z)));
                var current=p.position;
                if op.f==1.{current=p.previous;}
                if op.f==2.{current=p.color;}
                if op.f==3.{current=p.normal;}
                let value=select(interpolate3(current,sample,op.d),add3(current,scale(sample,op.d)),op.e!=0.);
                if op.f==0.{p.position=value;}
                if op.f==1.{p.previous=value;}
                if op.f==2.{p.color=value;}
                if op.f==3.{p.normal=value;}
            }
            case 14u:{
                let channel=u32(op.a);
                var current=scalar_of(p,unfaded,channel);
                var value=op.c;
                switch u32(op.b){
                    case 1u:{value=product(value,op.d);}
                    case 2u:{value=add(value,op.d);}
                    case 3u:{value=add(current,product(value,op.f));}
                    case 4u:{value=product(value,current);}
                    case 5u:{value=add(value,current);}
                    case 6u:{value=clamp(current,op.c,op.d);}
                    case 7u:{current=op.d;}
                    case 8u:{value=add(current,product(product(value,op.f),op.d));}
                    default:{}
                }
                let next=interpolate(current,value,op.e);
                p=with_scalar(p,channel,next);
                if channel==8u {
                    unfaded=clamp(next,0.,1.);
                    p.alpha=product(unfaded,fade);
                }
            }
            case 15u,21u,23u:{} // coefficients for the following command
            case 16u:{
                let toward=add3(xyz,-p.position);
                let d=root(squared(toward));
                if d>0. {
                    let reach=select(d,1.,d<op.f);
                    var w=reach;
                    if op.e==0. {w=1.;}
                    if abs(op.e)==0.125 {w=root(root(root(reach)));}
                    if abs(op.e)==0.25 {w=root(root(reach));}
                    if abs(op.e)==0.5 {w=root(reach);}
                    if abs(op.e)==2. {w=product(reach,reach);}
                    if op.e>0. {w=divide(1.,w);}
                    let axes=commands[link.first+n-1u];
                    let pull=scale(toward,divide(product(op.d,w),d));
                    let force=mul3(pull,vec3(axes.a,axes.b,axes.c));
                    p.velocity=add3(p.velocity,scale(force,op.g));
                }
            }
            case 17u:{
                let seed=vec2(u32(op.b)|(u32(op.c)<<16u),u32(op.d)|(u32(op.e)<<16u));
                var push=vec3<f32>(0.);
                while n+1u<link.count && commands[link.first+n+1u].kind==18u {
                    n++;
                    let band=commands[link.first+n];
                    let sample=turbulence(seed,scale(p.position,band.d));
                    push=add3(push,mul3(sample,vec3(band.a,band.b,band.c)));
                }
                p.velocity=add3(p.velocity,scale(push,op.a));
            }
            case 19u:{
                for(var iteration=0u;iteration<u32(op.f);iteration++){
                    let offset=add3(p.position,-xyz);
                    let d=root(squared(offset));
                    if d==0. || (d>=op.d && d<=op.e) {break;}
                    let normal=scale(offset,divide(1.,d));
                    let next=add3(xyz,scale(normal,clamp(d,op.d,op.e)));
                    if all(next==p.position) {break;}
                    p.position=next;
                }
            }
            case 20u:{
                var dir=add3(p.position,-xyz);
                if op.e!=0. {
                    let d=root(squared(dir));
                    if d>0. {dir=scale(dir,divide(1.,d));} else {dir=vec3(0.);}
                }
                p.normal=scale(dir,op.d);
            }
            case 22u:{
                let pivot=commands[link.first+n-1u];
                p.position=turned(p.position,pivot,xyz,op.d);
                p.previous=turned(p.previous,pivot,xyz,op.d);
            }
            case 24u:{
                let cp=commands[link.first+n-1u];
                let offset=add3(p.position,-vec3(cp.a,cp.b,cp.c));
                let d=squared(mul3(offset,vec3(cp.d,cp.e,cp.f)));
                if op.f==0. || (op.a<=d && d<=op.b) {
                    var t=f32(d>=op.b);
                    if op.a!=op.b {t=clamp(divide(add(d,-op.a),add(op.b,-op.a)),0.,1.);}
                    let channel=u32(op.g)&15u;
                    var current=p.alpha2;
                    if channel==0u {current=p.radius;}
                    if channel==8u {current=unfaded;}
                    var value=interpolate(op.c,op.d,t);
                    if op.g>=16. {value=product(value,current);}
                    let next=interpolate(current,value,op.e);
                    if channel==0u {p.radius=max(next,0.);}
                    if channel==5u {p.alpha2=clamp(next,0.,1.);}
                    if channel==8u {
                        unfaded=clamp(next,0.,1.);
                        p.alpha=product(unfaded,fade);
                    }
                }
            }
            case 25u:{
                let axis=commands[link.first+n-1u];
                let tangent=cross3(vec3(axis.a,axis.b,axis.c),add3(p.position,-xyz));
                p.velocity=add3(p.velocity,scale(scale(normalized(tangent),op.d),op.e));
            }
            case 26u:{
                let d=root(squared(add3(p.position,-xyz)));
                if d<=op.d {
                    let r=divide(d,op.d);
                    var keep=r;
                    if op.e==0. {keep=1.;}
                    if op.e==0.125 {keep=root(root(root(r)));}
                    if op.e==0.25 {keep=root(root(r));}
                    if op.e==0.5 {keep=root(r);}
                    if op.e==2. {keep=product(r,r);}
                    p.velocity=scale(p.velocity,keep);
                    p.position=add3(p.previous,scale(add3(p.position,-p.previous),keep));
                }
            }
            case 27u:{
                let speed=root(squared(p.velocity));
                if op.b>0. && speed>op.b {
                    p.velocity=scale(normalized(p.velocity),op.b);
                }else if speed>0. && speed<op.a {
                    p.velocity=scale(normalized(p.velocity),op.a);
                }
                let travel=add3(p.position,-p.previous);
                let reach=product(op.b,op.c);
                if reach>0. && root(squared(travel))>reach {
                    p.position=add3(p.previous,scale(normalized(travel),reach));
                }
            }
            case 28u:{
                let delta=add3(p.position,-select(add3(p.position,p.velocity),xyz,op.f!=0.));
                if delta.x!=0. || delta.y!=0. {
                    let angle=add(add(facing(delta.y,delta.x),3.141592653589793),op.d);
                    if op.g!=0. {p.yaw=interpolate(p.yaw,angle,op.e);}
                    else {p.roll=interpolate(p.roll,angle,op.e);}
                }
            }
            case 29u:{
                if op.d==0. {p.position=add3(p.position,xyz);}
                if op.d==1. || (op.d==0. && op.e!=0.) {p.previous=add3(p.previous,xyz);}
                if op.d==2. {p.color=clamp(add3(p.color,xyz),vec3(0.),vec3(1.));}
                if op.d==3. {p.normal=normalized(add3(p.normal,xyz));}
            }
            case 30u:{
                var normal=rotation(xyz,op.d,p.normal);
                if op.e!=0. {normal=normalized(normal);}
                p.normal=scale(normal,op.f);
            }
            case 31u:{p.color=interpolate3(p.color,xyz,op.d);}
            case 32u:{
                saved_pos=p.position;
                saved_vel=p.velocity;
                if op.g!=0. {
                    p.position=xyz;
                    p.velocity=vec3(op.d,op.e,op.f);
                }else{
                    let other=u32(op.a)|(u32(op.b)<<16u);
                    p.position=previous[other].position;
                    p.velocity=previous[other].velocity;
                }
            }
            case 33u:{
                let d=root(squared(add3(p.position,-saved_pos)));
                p.position=saved_pos;
                p.velocity=saved_vel;
                var t=f32(d>=op.b);
                if op.a!=op.b {t=clamp(divide(add(d,-op.a),add(op.b,-op.a)),0.,1.);}
                let value=interpolate(op.c,op.d,t);
                if op.f!=0. {
                    unfaded=clamp(interpolate(unfaded,product(value,link.alpha),op.e),0.,1.);
                    p.alpha=product(unfaded,fade);
                } else {p.alpha2=clamp(interpolate(p.alpha2,value,op.e),0.,1.);}
            }
            case 34u:{
                let delta=scale(add3(xyz,-p.position),op.d);
                p.position=add3(p.position,delta);
                p.previous=add3(p.previous,delta);
            }
            case 35u:{p.normal=xyz;}
            case 36u:{
                p.position=add3(p.position,xyz);
                p.previous=add3(p.previous,scale(xyz,op.d));
            }
            case 37u:{
                p.alpha2=clamp(interpolate(p.alpha2,interpolate(op.a,op.b,op.c),op.d),0.,1.);
            }
            case 38u:{
                p.position=held(xyz,p.position,op.d,op.e);
                p.previous=held(xyz,p.previous,op.d,op.e);
            }
            case 39u:{
                let d=root(squared(p.velocity));
                var t=f32(d>=op.b);
                if op.a!=op.b {t=clamp(divide(add(d,-op.a),add(op.b,-op.a)),0.,1.);}
                p.roll=interpolate(p.roll,interpolate(op.c,op.d,t),op.e);
            }
            case 40u:{
                let key=commands[link.first+n-1u];
                let seed=vec2(u32(key.a)|(u32(key.b)<<16u),u32(key.c)|(u32(key.d)<<16u));
                let weight=scalar_noise(seed,vec4(scale(p.position,op.c),op.d));
                var value=interpolate(op.a,op.b,weight);
                if op.g!=0. {value=product(value,0.017453292519943295);}
                if op.f!=0. {value=add(p.roll,product(value,op.e));}
                p.roll=value;
            }
            case 41u:{
                let origin=commands[link.first+n-1u];
                let delta=add3(p.position,-vec3(origin.a,origin.b,origin.c));
                if op.d<=0. || squared(delta)<=product(op.d,op.d) {
                    let v=mul3(delta,xyz);
                    let d=add(product(p.radius,op.e),-add(add(v.x,v.y),v.z));
                    let next=add3(p.position,scale(xyz,max(d,0.)));
                    if any(next!=p.position) {p.position=next;}
                }
            }
            case 42u:{
                let start=scalar_of(p,unfaded,u32(op.a));
                let target_value=scalar_of(p,unfaded,u32(op.b));
                let next=interpolate(start,target_value,op.d);
                p=with_scalar(p,u32(op.c),next);
                if u32(op.c)==8u {
                    unfaded=clamp(next,0.,1.);
                    p.alpha=product(unfaded,fade);
                }
            }
            case 43u:{
                let next=interpolate3(vector_of(p,u32(op.a)),vector_of(p,u32(op.b)),op.d);
                switch u32(op.c){
                    case 1u:{p.previous=next;}
                    case 2u:{p.color=next;}
                    case 3u:{p.normal=next;}
                    default:{p.position=next;}
                }
            }
            default:{}
        }
    }
    raw_alpha[capacity-raw_in+i]=unfaded;
    output[i]=p;
}
