layout(location=0) in vec3 position;
layout(location=1) in vec3 value;
layout(location=2) in vec4 placement;
layout(location=3) in vec4 variation;
uniform int kind;
uniform bool shadowPass;
out vec3 pos, data;
void main() {
    pos = position;
    data = value;
    if (kind == 1) {
        vec3 p = position*placement.w;
        p.xz = mat2(variation.x,variation.y,-variation.y,variation.x)*p.xz;
        p.xz *= .72 + .65*variation.w;
        pos = placement.xyz+p;
        data = mix(value, value*vec3(1.32,1.17,.70),variation.z) * (.72+.53*variation.w);
    }
    if (kind == 2) pos += placement.xyz;
    if (shadowPass) {
        gl_Position = vec4(shadowPosition(pos),1.);
        return;
    }
    vec3 d = vec3(pos.x,pos.y*mirror,pos.z)-eye;
    float z = dot(d,forwardAxis);
    vec2 projected = vec2(dot(d,rightAxis),dot(d,upAxis))/lens;
    gl_Position = vec4(projected,z*1.00075-.30011,z);
}
