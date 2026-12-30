// Video load: GPU code only. It makes the test frames and hashes decoded frames on the card.
#include <cstdint>
__device__ __forceinline__ uint32_t H(uint32_t i){i*=2654435761u;i^=i>>15;i*=0x85ebca6bu;return i^(i>>13);}
// Fills NV12 frame number f, w x h pixels (brightness plane, then the half-height colour plane).
// Moving gradients, texture and noise give the encoder plenty of motion search and detail to code.
// Launch with 16 x 16 thread blocks covering w x (h*3/2).
extern "C" __global__ void gen(uint8_t*p,size_t pitch,int f,int w,int h){int x=blockIdx.x*16+threadIdx.x,y=blockIdx.y*16+threadIdx.y;if(x>=w||y>=h*3/2)return;int v;
  if(y<h){int bx=(x+f*7)>>3,by=(y+f*3)>>3;v=((x+f*5)*255/w+(H(bx*7919+by)&63)+(H(x*31+y*17+f*101)&15)+(((x+y+f*11)>>5&1)?40:0))&255;}else v=96+(H((x>>4)*13+(y>>4)*7+f)&63);p[y*pitch+x]=v;}
// Adds a hash of a w x h byte image into *o. Launch with 64 x 8 thread blocks, one block per 8 rows.
// Every word is mixed with its place and then once more before it is added. Mixed only once, the same bit wrong
// in two words, as from a bad data line, could cancel out.
extern "C" __global__ void hashf(const uint8_t*p,size_t pitch,int w,int h,unsigned long long*o){int y=blockIdx.x*8+threadIdx.y,t=threadIdx.x;if(y>=h)return;unsigned long long s=0;
  for(int x=t*4;x<w;x+=256){uint32_t v=*(const uint32_t*)(p+y*pitch+x);s+=(unsigned long long)H(v^H(y*4099+x))*0x9E3779B97F4A7C15ull;}atomicAdd(o,s);}
