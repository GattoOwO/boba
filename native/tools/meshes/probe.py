"""probe.py IN.ll OUT.ll: the same mesh program, which writes all it hands on into u0, space9 too: for group g (counted by the draw from the root
constant b9 on) 16 bytes of counts, 128 vertices of 28 words, 128 triangles of 4 words. Program outputs only, before the card rounds anything."""
import re,sys
VS=28*4; GS=16+128*VS+128*16
def probe(t):
    global VS,GS
    m=re.search(r'^!dx\.resources = !\{!(\d+)\}',t,re.M); rid=m[1]
    r=re.search(r'^!%s = !\{(.*)\}$'%rid,t,re.M)[1].split(', ')
    sig={}
    # rows of the outputs: element id -> first word
    ent=re.search(r'^!dx\.entryPoints = !\{!(\d+)\}',t,re.M)[1]; e=re.search(r'^!%s = !\{(.*)\}$'%ent,t,re.M)[1].split(', ')
    sigs=re.search(r'^%s = !\{(.*)\}$'%e[2],t,re.M)[1].split(', ')[1]
    at=0; elems=[]
    for x in re.search(r'^%s = !\{(.*)\}$'%sigs,t,re.M)[1].split(', '):
        q=re.search(r'^%s = !\{(.*)\}$'%x,t,re.M)[1]
        q=re.match(r'i32 (\d+), !"([^"]*)", i8 (\d+), i8 (\d+), !(\d+), i8 (\d+), i32 (\d+), i8 (\d+)',q)
        sig[int(q[1])]=at; elems.append((q[2],int(q[1]),int(q[8]),at)); at+=int(q[7])*int(q[8])
    VS=(28 if at<=28 else 56 if at<=56 else 72)*4; GS=16+128*VS+128*16; assert at<=72,at
    ids=[int(x) for x in re.findall(r'^!(\d+) = ',t,re.M)]; n=max(ids)+1
    t=re.sub(r'^!%s = !\{.*\}$'%rid,'!%s = !{%s}'%(rid,', '.join([r[0],'!%d'%n]+r[2:])) if r[1]=='null' else 'X',t,flags=re.M)
    t+='\n!%d = !{!%d}\n!%d = !{i32 0, %%struct.RWByteAddressBufferP* undef, !"", i32 9, i32 0, i32 1, i32 11, i1 false, i1 false, i1 false, null}\n'%(n,n+1,n+1)
    # flags of the entry
    vv=re.search(r'^!dx\.valver = !\{!(\d+)\}',t,re.M)[1]; new=int(re.search(r'^!%s = !\{i32 1, i32 (\d+)\}'%vv,t,re.M)[1])>=8
    pid=e[4]; p=re.search(r'^%s = !\{(.*)\}$'%re.escape(pid),t,re.M)[1]; q=re.sub(r'(i32 0, i64 )(-?\d+)',lambda m:m[1]+str(int(m[2])|(0 if new else 0x10000)),p)
    t=t.replace('%s = !{%s}'%(pid,p),'%s = !{%s}'%(pid,q))
    t=re.sub(r'^(define void)','%struct.RWByteAddressBufferP = type { i32 }\n\n\\1',t,1,flags=re.M)
    head='''  %pg0 = call i32 @dx.op.groupId.i32(i32 94, i32 0)
  %ph0 = call %dx.types.Handle @dx.op.createHandleFromBinding(i32 217, %dx.types.ResBind { i32 0, i32 0, i32 9, i8 1 }, i32 0, i1 false)
  %ph = call %dx.types.Handle @dx.op.annotateHandle(i32 216, %dx.types.Handle %ph0, %dx.types.ResourceProperties { i32 4107, i32 0 })
  %pb = mul i32 %pg0, '''+str(GS)+'\n'
    t=re.sub(r'(define void @\w+\(\)[^{]*\{\n(?:entry:\n)?)',lambda m:m[1]+head,t,1)
    k=[0]
    def st(off,ty,val,mask=1,more=None):
        v=(more or [val])+['undef']*3
        return '  call void @dx.op.rawBufferStore.%s(i32 140, %%dx.types.Handle %%ph, i32 %s, i32 undef, %s, i8 %d, i32 4)\n'%('f32' if ty=='float' else 'i32',off,', '.join('%s %s'%(ty,x) for x in v[:4]),mask)
    out=[]; 
    for l in t.split('\n'):
        out.append(l)
        m=re.match(r'  call void @dx\.op\.storeVertexOutput\.(\w+)\(i32 171, i32 (\d+), i32 (\S+), i8 (\d+), (\w+) (\S+), i32 (\S+)\)',l)
        if m:
            k[0]+=1; i=k[0]; ty=m[5]; assert m[3]=='0',l; w=sig[int(m[2])]+int(m[4])
            out.append('  %%pa%d = mul i32 %s, %d\n  %%pq%d = add i32 %%pa%d, %%pb\n  %%pr%d = add i32 %%pq%d, %d'%(i,m[7],VS,i,i,i,i,16+4*w)); out.append(st('%%pr%d'%i,ty,m[6]).rstrip()); continue
        m=re.match(r'  call void @dx\.op\.emitIndices\(i32 169, i32 (\S+), i32 (\S+), i32 (\S+), i32 (\S+)\)',l)
        if m:
            k[0]+=1; i=k[0]
            out.append('  %%pa%d = mul i32 %s, 16\n  %%pq%d = add i32 %%pa%d, %%pb\n  %%pr%d = add i32 %%pq%d, %d'%(i,m[1],i,i,i,i,16+128*VS)); out.append(st('%%pr%d'%i,'i32',None,15,[m[2],m[3],m[4],'1']).rstrip()); continue
        m=re.match(r'  call void @dx\.op\.setMeshOutputCounts\(i32 168, i32 (\S+), i32 (\S+)\)',l)
        if m: out.append(st('%pb','i32',None,7,[m[1],m[2],'1']).rstrip())
    t='\n'.join(out)
    for ty,n2 in (('f32','float'),('i32','i32')):
        if '@dx.op.rawBufferStore.%s('%ty in t and 'declare void @dx.op.rawBufferStore.%s('%ty not in t:
            a=re.search(r'^declare void @dx\.op\.emitIndices\(.*\) (#\d+)',t,re.M)[1]
            t=re.sub(r'^(declare void @dx\.op\.emitIndices)','declare void @dx.op.rawBufferStore.%s(i32, %%dx.types.Handle, i32, i32, %s, %s, %s, %s, i8, i32) %s\n\n\\1'%(ty,n2,n2,n2,n2,a),t,1,flags=re.M)
    if 'declare i32 @dx.op.groupId.i32' not in t: t=re.sub(r'^(declare void @dx\.op\.emitIndices)','declare i32 @dx.op.groupId.i32(i32, i32) #0\n\n\\1',t,1,flags=re.M)
    return t,elems
if __name__=='__main__':
    t,e=probe(open(sys.argv[1],encoding='utf8').read()); open(sys.argv[2],'w',encoding='utf8',newline='\n').write(t)
    if len(sys.argv)>3: print(e)
