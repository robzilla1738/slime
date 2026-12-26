in vec3 pos, data;
uniform int kind;
uniform highp sampler2DShadow occlusion;
out vec4 color;

vec3 terrain(vec3 n) {
    vec4 broad = texture(material,pos.xz/117.);
    vec4 fine = texture(material,(pos.xz+pos.y*vec2(.61,-.2))/24.);
    float slope = 1.-n.y;
    float h = pos.y + (broad.w-.5)*8. + 2.*fine.x;
    vec3 grass = mix(vec3(.18,.34,.22),vec3(.68,.68,.29),smoothstep(.22,.82,broad.y));
    grass *= (.8 + .38*fine.a + .18*fine.r);
    vec4 cliff = texture(material,vec2(pos.x+pos.z*.64,pos.y*2.+pos.x*.19)/35.);
    vec3 stone = mix(vec3(.15,.19,.23),vec3(.73,.65,.55),cliff.r+.32*fine.r);
    stone *= .76 + .38*cliff.b + .10*sin(pos.y*1.7 + broad.b*7. + fine.x*3.);
    vec3 base = mix(grass,stone,smoothstep(.11,.43,slope+fine.x*.26+h*.0018));
    base = mix(vec3(.79,.65,.43),base,smoothstep(.5,2.3,pos.y+fine.b));
    base = mix(base,vec3(.955,.967,1.),smoothstep(48.,55.,h + 14.*broad.y - 27.*slope));
    return base;
}

void main() {
    vec3 facet = normalize(cross(dFdx(pos),dFdy(pos)));
    if (dot(facet,vec3(eye.x,eye.y*mirror,eye.z)-pos)<0.) facet = -facet;
    if (pos.y<0.) discard;
    vec3 n = kind == 0 ? normalize(normalize(data)+.19*facet) : facet;
    vec3 base = kind == 0 ? terrain(n) : data;
    vec3 shadow = shadowPosition(pos+n*.33)*.5+.5;
    float direct = texture(occlusion,shadow-vec3(0.,0.,.0004));
    float light = max(0.,dot(n,sun))*direct;
    vec3 ambient = mix(vec3(.34,.40,.54),vec3(.76,.82,.9),n.y*.5+.5);
    vec3 lit = base*(ambient + vec3(1.,.81,.53)*light);
    if (kind == 2) {
        lit *= .90 + .18*texture(material,vec2(pos.x+pos.z,pos.y)*.11).a;
        if (base.r>1.2) lit = base;
    }
    if (kind == 0) {
        lit = mix(vec3(.71,.88,.79),lit,smoothstep(0.,.32,pos.y));
    }
    color = vec4(atmosphere(lit,pos),1.);
}
