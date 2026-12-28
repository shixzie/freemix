/*{
  "ISFVSN":"2",
  "INPUTS":[
    {"NAME":"inputImage","TYPE":"image"},
    {"NAME":"blue","TYPE":"float","MIN":0,"MAX":1,"DEFAULT":0.5},
    {"NAME":"flip","TYPE":"bool","DEFAULT":true},
    {"NAME":"wave","TYPE":"audio"},
    {"NAME":"spectrum","TYPE":"audioFFT","MAX":8}
  ],
  "PASSES":[
    {"TARGET":"history","PERSISTENT":true,"FLOAT":true,"WIDTH":"$WIDTH/2","HEIGHT":"$HEIGHT/2"},
    {"TARGET":"intermediate"},{}
  ]
}*/
void main() {
    if (PASSINDEX == 0) {
        float count = IMG_THIS_PIXEL(history).r + 1.0;
        gl_FragColor = vec4(count, DATE.x, TIME, float(FRAMEINDEX + 1));
    } else if (PASSINDEX == 1) {
        vec4 h = IMG_THIS_NORM_PIXEL(history);
        vec4 src = IMG_THIS_PIXEL(inputImage);
        bool ok = IMG_SIZE(history) == vec2(32,16) && h.r == h.a && h.g > 2020.0 &&
                  h.b == h.r / 16.0 && TIMEDELTA == (FRAMEINDEX == 0 ? 0.0 : 0.0625);
        bool tone = FRAMEINDEX % 2 == 0;
        float first = IMG_PIXEL(wave, vec2(0.5)).r;
        float bin = IMG_PIXEL(spectrum, vec2(0.5)).r;
        ok = ok && IMG_SIZE(wave) == vec2(1024,1) && IMG_SIZE(spectrum) == vec2(8,1) &&
             first == (tone ? 0.75 : 0.5) && freemix_Onset == tone &&
             (freemix_Level > 0.25) == tone && (freemix_Envelope > 0.25) == tone &&
             (freemix_Bands[4] > 0.25) == tone && (bin > 0.25) == tone;
        gl_FragColor = ok && flip ? vec4(src.b, src.g, blue, src.a) : vec4(1.0,0.0,1.0,1.0);
    } else {
        gl_FragColor = IMG_THIS_PIXEL(intermediate);
    }
}
