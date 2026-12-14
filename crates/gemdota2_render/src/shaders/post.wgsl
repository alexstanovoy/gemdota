@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var hdr: texture_2d<f32>;

@group(0) @binding(2) var selection: texture_2d<f32>;

fn border(p:vec2i)->vec4f{
    let center = textureLoad(selection,p,0);
    if center.a>0.0 {return vec4f(0);}
    let offsets=array(vec2i(-1,0),vec2i(1,0),vec2i(0,-1),vec2i(0,1));
    var best=vec4f(0);
    for(var j=0u;j<4u;j++){
        let q=clamp(p+offsets[j],vec2i(0),vec2i(frame.viewport)-1);
        let neighbor=textureLoad(selection,q,0);
        if neighbor.a>best.a {best=neighbor;}
    }
    return best;
}

@vertex fn fullscreen(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    let triangle = array(vec2f(-1, -1), vec2f(3, -1), vec2f(-1, 3));
    return vec4f(triangle[index], 0, 1);
}

@fragment fn composite(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let pixel = textureLoad(hdr, vec2i(position.xy), 0);
    let linear = dota_filmic(max(pixel.rgb * frame.sun_exposure.w, vec3f(0.0)));
    let edge=border(vec2i(position.xy));
    return vec4f(display(mix(linear,edge.rgb,edge.a), frame.encode_srgb),max(edge.a,pixel.a));
}
