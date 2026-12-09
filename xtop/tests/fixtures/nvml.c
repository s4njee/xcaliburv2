#include <stdint.h>
#include <string.h>
typedef void *device;
int nvmlInit_v2(void) {return 0;}
int nvmlShutdown(void) {return 0;}
int nvmlDeviceGetCount_v2(unsigned *n) {*n=1;return 0;}
int nvmlDeviceGetHandleByIndex_v2(unsigned i,device *d) {if(i)return 1;*d=(device)1;return 0;}
int nvmlDeviceGetName(device d,char *out,unsigned size) {strncpy(out,"NVML ABI fixture",size);return 0;}
int nvmlDeviceGetUUID(device d,char *out,unsigned size) {strncpy(out,"GPU-fixture",size);return 0;}
int nvmlDeviceGetUtilizationRates(device d,unsigned *out) {out[0]=37;out[1]=12;return 0;}
int nvmlDeviceGetMemoryInfo(device d,uint64_t *out) {out[0]=32ULL<<30;out[1]=24ULL<<30;out[2]=8ULL<<30;return 0;}
int nvmlDeviceGetTemperature(device d,unsigned sensor,unsigned *out) {*out=64;return 0;}
int nvmlDeviceGetPowerUsage(device d,unsigned *out) {*out=123000;return 0;}
int nvmlDeviceGetClockInfo(device d,unsigned clock,unsigned *out) {*out=1400;return 0;}
int nvmlDeviceGetEncoderUtilization(device d,unsigned *out,unsigned *period) {*out=25;*period=1000;return 0;}
int nvmlDeviceGetDecoderUtilization(device d,unsigned *out,unsigned *period) {*out=11;*period=1000;return 0;}

struct pci {char legacy[16];unsigned domain,bus,device,device_id,subsystem;char bus_id[32];};
int nvmlDeviceGetPciInfo_v3(device d,struct pci *p) {memset(p,0,sizeof(*p));p->bus=0x12;p->device=2;strcpy(p->bus_id,"00000000:12:02.3");return 0;}
