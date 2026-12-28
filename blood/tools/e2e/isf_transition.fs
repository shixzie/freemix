/*{
  "ISFVSN":"2",
  "INPUTS":[
    {"NAME":"startImage","TYPE":"image"},
    {"NAME":"endImage","TYPE":"image"},
    {"NAME":"progress","TYPE":"float","MIN":0,"MAX":1,"DEFAULT":0}
  ],
  "PASSES":[
    {"TARGET":"extentCheck","WIDTH":"ceil($WIDTH / 2.0)","HEIGHT":"max(1, floor($HEIGHT * $progress))"},
    {}
  ]
}*/
void main() {
    vec2 sourceSize = IMG_SIZE(startImage);
    vec2 expected = vec2(ceil(sourceSize.x / 2.0), max(1.0, floor(sourceSize.y * progress)));
    if (PASSINDEX == 0) {
        gl_FragColor = RENDERSIZE == expected ? vec4(1.0) : vec4(0.0);
    } else if (IMG_SIZE(extentCheck) == expected && IMG_THIS_NORM_PIXEL(extentCheck).r > 0.99) {
        gl_FragColor = isf_FragNormCoord.x < progress ? IMG_THIS_PIXEL(endImage) : IMG_THIS_PIXEL(startImage);
    } else {
        gl_FragColor = vec4(1.0, 0.0, 1.0, 1.0);
    }
}
