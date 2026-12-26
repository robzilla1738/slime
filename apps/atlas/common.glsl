precision highp float;
precision highp int;
uniform vec3 eye, rightAxis, upAxis, forwardAxis, center;
uniform vec2 lens;
uniform float mirror;
uniform sampler2D material;
const vec3 sun = normalize(vec3(0.255,0.367,-0.92));
const vec3 east = normalize(cross(vec3(0.,1.,0.),sun));
const vec3 north = cross(sun,east);

vec3 shadowPosition(vec3 p) {
    vec3 d = p-center;
    return vec3(dot(d,east)/390.,dot(d,north)/390.,-dot(d,sun)/520.);
}

vec3 horizon(vec3 ray) {
    float haze = pow(max(dot(ray,sun),0.),5.);
    return mix(vec3(.66,.81,.84),vec3(1.,.807,.6),haze);
}

vec3 atmosphere(vec3 color, vec3 p) {
    vec3 delta = p-eye;
    float d = length(delta.xz);
    float fog = max(smoothstep(145.,314.,d),1.-exp(-d*.0032));
    return mix(color,horizon(normalize(delta)),fog);
}
