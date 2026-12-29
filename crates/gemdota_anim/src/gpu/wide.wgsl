// Two-limb arithmetic for WebGPU. Least significant word comes first.
fn add64(a: vec2u, b: vec2u) -> vec2u {
    let low = a.x + b.x;
    return vec2u(low, a.y + b.y + select(0u, 1u, low < a.x));
}

fn sub64(a: vec2u, b: vec2u) -> vec2u {
    return add64(a, add64(~b, vec2u(1u, 0u)));
}

fn product(a: u32, b: u32) -> vec2u {
    let x = a & 65535u;
    let y = a >> 16u;
    let z = b & 65535u;
    let w = b >> 16u;
    let low = x * z;
    let mid = (low >> 16u) + (x * w & 65535u) + (y * z & 65535u);
    return vec2u(a * b, y * w + ((x*w) >> 16u) + ((y*z) >> 16u) + (mid >> 16u));
}

fn signed_product(a: i32, b: i32) -> vec2u {
    let p = product(u32(a), u32(b));
    return vec2u(p.x, p.y - select(0u, u32(b), a < 0) - select(0u, u32(a), b < 0));
}

fn shr16(p: vec2u) -> u32 {
    return (p.x >> 16u) | (p.y << 16u);
}

fn mul16(a: i32, b: i32) -> i32 {
    return i32(shr16(signed_product(a,b)));
}

// Precondition n.y < d. Quotient and remainder, in that order.
fn division(n: vec2u, d: u32) -> vec2u {
    if n.y == 0u { return vec2u(n.x/d,n.x%d); }
    var q = 0u;
    var r = n.y;
    for (var i=32u; i>0u; i--) {
        let carry = r >> 31u;
        r = (r << 1u) | ((n.x >> (i - 1u)) & 1u);
        let ge = carry != 0u || r >= d;
        r -= select(0u, d, ge);
        q = (q << 1u) | select(0u, 1u, ge);
    }
    return vec2u(q,r);
}

fn ratio(n: u32, d: u32) -> u32 {
    if n >= d { return 65536u; }
    return division(vec2u(n<<16u,n>>16u),d).x;
}

fn less(a: vec2u, b: vec2u) -> bool {
    return a.y < b.y || (a.y == b.y && a.x < b.x);
}

fn isqrt64(n: vec2u) -> u32 {
    var root = 0u;
    for (var bit=0x40000000u; bit!=0u; bit=bit>>1u) {
        let candidate = root | bit;
        root = select(candidate, root, less(n, product(candidate,candidate)));
    }
    return root;
}

fn mul_weight(a: u32, b: u32) -> u32 {
    return shr16(product(a,b));
}

fn scaled_time(delta: vec2u, clip: u32, game: u32) -> vec2u {
    if clip == 0u { return vec2u(0u); }
    if clip == game { return vec2u(delta.x << 16u,(delta.x >> 16u) | (delta.y << 16u)); }
    let lo = product(delta.x,clip);
    let hi = add64(product(delta.y,clip),vec2u(lo.y,0u));
    let a = division(hi,game);
    let b = division(vec2u(lo.x,a.y),game);
    let fraction = ratio(b.y,game);
    return vec2u((b.x << 16u) | fraction,(a.x << 16u) | (b.x >> 16u));
}

// Floating estimates bound the initial work on the product path. Correct in
// integer space and accept only a proved floor. The integer oracle needs no
// floating-point capability or approximation.
fn approximate(n:vec2u)->f32 {
    return f32(n.y)*4294967296.0 + f32(n.x);
}

fn estimate_product(q:u32,d:u32,root:bool)->vec2u {
    return product(q,select(d,q,root));
}

fn refine(n:vec2u,d:u32,root:bool)->u32 {
    let value=approximate(n);
    let estimate=u32(select(value/f32(d),sqrt(value),root));
    let p=estimate_product(estimate,d,root);
    let over=less(n,p);
    let error=select(sub64(n,p),sub64(p,n),over);
    let slope=select(d,max(1u,estimate*2u),root);
    let correction=u32(approximate(error)/f32(slope));
    var q=select(estimate+correction,estimate-correction,over);
    if less(n,estimate_product(q,d,root)) {
        q--;
    } else if !less(n,estimate_product(q+1u,d,root)){
        q++;
    }
    if !less(n,estimate_product(q,d,root)) && less(n,estimate_product(q+1u,d,root)){
        return q;
    }
    if root{return isqrt64(n);}
    return division(n,d).x;
}
