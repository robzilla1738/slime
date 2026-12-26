in vec2 uv;
out vec4 color;
uniform sampler2D reflection;
uniform float time;

vec3 sky(vec3 d) {
    float high = max(0.,d.y);
    float alignment = max(0.,dot(sun,d));
    vec3 c = mix(horizon(d),vec3(.105,.34,.61),pow(smoothstep(0.,.86,high),.56));
    vec2 cloud = (eye.xz + 80.*d.xz/(.06+high))/390. + vec2(time*.0018,0.);
    float veil = textureLod(material,cloud,0.).g + .09*textureLod(material,cloud*3.,0.).a;
    float cloudAmount = smoothstep(.54,.71,veil)*smoothstep(.01,.23,high);
    c = mix(c,mix(vec3(.97,.92,.83),vec3(.70,.78,.83),smoothstep(.63,.8,veil)),cloudAmount*.87);
    c += vec3(.35,.21,.105)*(pow(alignment,14.)+.86*pow(alignment,260.));
    return mix(horizon(d),mix(c,vec3(1.,.98,.82),smoothstep(.9988,.9991,alignment)),smoothstep(0.,.15,high));
}

vec3 lake(vec3 d) {
    float dist = -eye.y/d.y;
    vec2 p = eye.xz + d.xz*dist;
    vec2 shift = vec2(time*.011,time*.021);
    vec2 n = textureLod(material,p*vec2(.012,.054)+shift,0.).ba-.5;
    n += .52*(textureLod(material,p.yx*vec2(.11,.022)-shift,0.).ba-.5);
    vec2 hit = clamp(uv + vec2(.012,.046)*n,vec2(0.),vec2(1.));
    vec3 reflected = texture(reflection,hit).rgb;
    vec3 deep = mix(vec3(.025,.25,.32),vec3(.075,.52,.52),textureLod(material,p/80.,0.).g);
    float fresnel = .23+.64*pow(1.+d.y,3.0);
    vec3 water = mix(deep,reflected,fresnel);
    float glint = max(dot(reflect(d,normalize(vec3(n.x*.12,1.,n.y*.28))),sun),0.);
    water += vec3(1.,.82,.48)*(.16*pow(glint,50.)+.94*pow(glint,750.));
    return mix(water,horizon(d),smoothstep(110.,314.,dist));
}

void main() {
    vec2 p = (uv*2.-1.)*lens;
    vec3 d = normalize(forwardAxis + p.x*rightAxis + p.y*upAxis);
    d.y *= mirror;
    if (mirror > 0. && d.y < -.0001) color = vec4(lake(d),1.);
    else color = vec4(sky(d),1.);
}
