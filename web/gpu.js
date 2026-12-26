'use strict';

// Only retain a graded frame for assists, zoom or metering. The input texture
// itself is the metering source when no look is applied.
function monitorGpu(canvas) {
    const gl=canvas.getContext('webgl2',{alpha:false,antialias:false,depth:false,stencil:false,
        powerPreference:'low-power',preserveDrawingBuffer:false});
    if (!gl) return null;
    const vertex = '#version 300 es\n'+
        'out vec2 uv; void main(){ uv=vec2((gl_VertexID<<1)&2,gl_VertexID&2); gl_Position=vec4(uv*2.-1.,0.,1.); }';
    function program(fragment) {
        const p=gl.createProgram();
        for(const [type,src] of [[gl.VERTEX_SHADER,vertex],[gl.FRAGMENT_SHADER,fragment]]) {
            const sh=gl.createShader(type);
            gl.shaderSource(sh,src);gl.compileShader(sh);
            if(!gl.getShaderParameter(sh,gl.COMPILE_STATUS))throw Error(gl.getShaderInfoLog(sh));
            gl.attachShader(p,sh);gl.deleteShader(sh);
        }
        gl.linkProgram(p);
        if(!gl.getProgramParameter(p,gl.LINK_STATUS))throw Error(gl.getProgramInfoLog(p));
        gl.useProgram(p);
        const uniforms={};
        for(let i=0;i<gl.getProgramParameter(p,gl.ACTIVE_UNIFORMS);i++){
            const name=gl.getActiveUniform(p,i).name;
            uniforms[name]=gl.getUniformLocation(p,name);
        }
        return {p,...uniforms};
    }
    const grade=program(document.getElementById('gradePass').textContent.trim());
    gl.uniform1i(grade.inputTex,0);
    gl.uniform1i(grade.cubeTex,2);
    gl.uniform1i(grade.resolveTex,5);
    const display=program(document.getElementById('viewPass').textContent.trim());
    gl.uniform1i(display.inputTex,1);
    gl.uniform1i(display.referenceTex,3);
    const tex=gl.TEXTURE_2D;
    function texture(unit,type=tex) {
        const texture=gl.createTexture();
        gl.activeTexture(gl.TEXTURE0+unit);
        gl.bindTexture(type,texture);
        for(const a of [gl.TEXTURE_WRAP_S,gl.TEXTURE_WRAP_T,gl.TEXTURE_WRAP_R])
            gl.texParameteri(type,a,gl.CLAMP_TO_EDGE);
        for(const a of [gl.TEXTURE_MIN_FILTER,gl.TEXTURE_MAG_FILTER])gl.texParameteri(type,a,gl.LINEAR);
        return texture;
    }
    function fbo(t) {
        const frame=gl.createFramebuffer();
        gl.bindFramebuffer(gl.FRAMEBUFFER,frame);
        gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.COLOR_ATTACHMENT0,tex,t,0);
        return frame;
    }
    const raw=fbo(texture(0));
    const target=fbo(texture(1));
    texture(2,gl.TEXTURE_3D);
    function uploadCube(data,n) {
        gl.activeTexture(gl.TEXTURE2);
        // Imported LUTs may overshoot 0–1. Mix before clipping, as on the CPU.
        gl.texImage3D(gl.TEXTURE_3D,0,gl.RGB16F,n,n,n,0,gl.RGB,gl.FLOAT,data);
    }
    uploadCube(null,1);
    texture(5,gl.TEXTURE_3D);
    gl.texImage3D(gl.TEXTURE_3D,0,gl.RGB8,1,1,1,0,gl.RGB,gl.UNSIGNED_BYTE,null);
    let resolveReady=false;
    texture(3);
    gl.texImage2D(tex,0,gl.RGBA8,1,1,0,gl.RGBA,gl.UNSIGNED_BYTE,null);
    const tiny=fbo(texture(4));
    gl.texImage2D(tex,0,gl.RGBA8,256,144,0,gl.RGBA,gl.UNSIGNED_BYTE,null);
    gl.bindFramebuffer(gl.FRAMEBUFFER,null);
    let width=0, height=0, cachedCube, cachedRef, profile, strength;
    let allocated=false, dirty=true;
    const pixels=new Uint8Array(256*144*4);
    const point=new Uint8Array(4);
    const vertices=()=>gl.drawArrays(gl.TRIANGLES,0,3);
    function gradedFrame() {
        if(!profile && !strength)return raw;
        if(!allocated) {
            gl.activeTexture(gl.TEXTURE1);
            gl.texImage2D(tex,0,gl.RGBA8,width,height,0,gl.RGBA,gl.UNSIGNED_BYTE,null);
            allocated=true;
        }
        if(dirty) {
            gl.useProgram(grade.p);
            gl.uniform1i(grade.screenFlip,0);
            gl.bindFramebuffer(gl.FRAMEBUFFER,target);
            vertices();
            dirty=false;
        }
        return target;
    }
    function render(input,opt,ref,cube,zoom,cx,cy,newFrame) {
        const w=input.width,h=input.height;
        const resized=w!==width||h!==height;
        if(resized) {
            width=w;height=h;allocated=false;
            gl.viewport(0,0,w,h);
        }
        if(resized || newFrame) {
            gl.activeTexture(gl.TEXTURE0);
            if(resized)gl.texImage2D(tex,0,gl.RGBA,gl.RGBA,gl.UNSIGNED_BYTE,input);
            else gl.texSubImage2D(tex,0,0,0,gl.RGBA,gl.UNSIGNED_BYTE,input);
            dirty=true;
        }
        if(cube && cube!==cachedCube) {
            uploadCube(cube.table,cube.n);cachedCube=cube;dirty=true;
            gl.useProgram(grade.p);
            gl.uniform1f(grade.gridSize,cube.n);
            gl.uniform3fv(grade.domainMin,cube.low);
            gl.uniform3fv(grade.domainScale,cube.high.map((v,i)=>1/(v-cube.low[i])));
        }
        if(ref && ref!==cachedRef) {
            gl.activeTexture(gl.TEXTURE3);
            gl.texImage2D(tex,0,gl.RGBA,gl.RGBA,gl.UNSIGNED_BYTE,ref);cachedRef=ref;
        }
        const look=opt.log?(opt.curve==='resolve'?3:opt.curve==='linear'?2:1):0;
        if(look===3 && !resolveReady){
            gl.activeTexture(gl.TEXTURE5);
            gl.pixelStorei(gl.UNPACK_ALIGNMENT,1);
            gl.texImage3D(gl.TEXTURE_3D,0,gl.RGB8,33,33,33,0,gl.RGB,gl.UNSIGNED_BYTE,resolveBytes());
            gl.pixelStorei(gl.UNPACK_ALIGNMENT,4);
            resolveReady=true;
        }
        const amount=opt.lut&&cube?opt.amount/100:0;
        if(profile!==look || strength!==amount) {
            profile=look;strength=amount;dirty=true;
            gl.useProgram(grade.p);
            gl.uniform1i(grade.profile,profile);
            gl.uniform1f(grade.strength,strength);
        }
        if(zoom===1 && cx===.5 && cy===.5 && !opt.peak && !opt.zebra && !opt.false &&
                !opt.limits && !opt.key && !(ref&&opt.overlay)) {
            gl.bindFramebuffer(gl.FRAMEBUFFER,null);
            gl.useProgram(grade.p);
            gl.uniform1i(grade.screenFlip,opt.flip?-1:1);
            vertices();
            return;
        }
        const source=gradedFrame();
        gl.bindFramebuffer(gl.FRAMEBUFFER,null);
        gl.useProgram(display.p);
        gl.uniform1i(display.inputTex,source===raw?0:1);
        gl.uniform4f(display.crop,cx,cy,(opt.flip?-1:1)/zoom,1/zoom);
        gl.uniform4f(display.assist,opt.false?1:0,opt.zebra?opt.threshold/100:2,
            opt.peak?(105-opt.sensitivity)/255:-1,opt.key?opt.keyLevel/100:-1);
        gl.uniform3f(display.composite,ref&&opt.overlay?opt.opacity/100:0,
            ref?1:0,opt.limits&&opt.showBlack?opt.black/100:-1);
        gl.uniform1f(display.white,opt.limits&&opt.showWhite?opt.white/100:2);
        const peak=peaks[opt.peakColor];
        gl.uniform3f(display.tint,peak[0]/255,peak[1]/255,peak[2]/255);
        vertices();
    }
    let download=null;
    const pack=gl.createBuffer();
    gl.bindBuffer(gl.PIXEL_PACK_BUFFER,pack);
    gl.bufferData(gl.PIXEL_PACK_BUFFER,pixels.byteLength,gl.STREAM_READ);
    gl.bindBuffer(gl.PIXEL_PACK_BUFFER,null);
    function meter(onReady) {
        if(download && onReady)return false;
        gl.bindFramebuffer(gl.READ_FRAMEBUFFER,gradedFrame());
        gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER,tiny);
        gl.blitFramebuffer(0,0,width,height,0,0,256,144,gl.COLOR_BUFFER_BIT,gl.NEAREST);
        gl.bindFramebuffer(gl.FRAMEBUFFER,tiny);
        if(onReady)gl.bindBuffer(gl.PIXEL_PACK_BUFFER,pack);
        gl.readPixels(0,0,256,144,gl.RGBA,gl.UNSIGNED_BYTE,onReady?0:pixels);
        gl.bindFramebuffer(gl.FRAMEBUFFER,null);
        if(!onReady)return histogram(pixels);
        gl.bindBuffer(gl.PIXEL_PACK_BUFFER,null);
        // Avoid blocking a live frame on GPU readback. A static view can be measured immediately.
        download=gl.fenceSync(gl.SYNC_GPU_COMMANDS_COMPLETE,0);
        if(!download)return false;
        gl.flush();
        function collect() {
            if(gl.isContextLost())return;
            const result=gl.clientWaitSync(download,0,0);
            if(result===gl.TIMEOUT_EXPIRED){requestAnimationFrame(collect);return;}
            gl.deleteSync(download);download=null;
            if(result===gl.WAIT_FAILED || gl.isContextLost())return;
            gl.bindBuffer(gl.PIXEL_PACK_BUFFER,pack);
            gl.getBufferSubData(gl.PIXEL_PACK_BUFFER,0,pixels);
            gl.bindBuffer(gl.PIXEL_PACK_BUFFER,null);
            onReady(histogram(pixels));
        }
        requestAnimationFrame(collect);
        return true;
    }
    function inspect(u,v) {
        gl.bindFramebuffer(gl.FRAMEBUFFER,gradedFrame());
        gl.readPixels(Math.round(u*(width-1)),Math.round(v*(height-1)),1,1,gl.RGBA,gl.UNSIGNED_BYTE,point);
        gl.bindFramebuffer(gl.FRAMEBUFFER,null);
        return point;
    }
    return {render,meter,inspect,gl};
}
