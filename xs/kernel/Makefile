# xsfs.ko, built out of tree against an installed kernel's headers.
#
#   make                 the LTS kernel the plan prototypes against (xs-kernel.md)
#   make KVER=7.3.7-2-cachyos
#
# A module must be built with the compiler its kernel was: the CachyOS LTS kernel uses GCC,
# the mainline one Clang with LTO, so LLVM=1 follows the kernel's own .config.

KVER ?= 6.18.66-2-cachyos-lts
KDIR ?= /usr/lib/modules/$(KVER)/build
LLVM_FLAG := $(if $(shell grep -s '^CONFIG_CC_IS_CLANG=y' $(KDIR)/.config),LLVM=1)

all:
	$(MAKE) -C $(KDIR) M=$(CURDIR) $(LLVM_FLAG) modules

clean:
	$(MAKE) -C $(KDIR) M=$(CURDIR) $(LLVM_FLAG) clean

.PHONY: all clean
