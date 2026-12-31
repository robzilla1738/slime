KDIR ?= /lib/modules/$(shell uname -r)/build
PWD  := $(shell pwd)

all:
	$(MAKE) -C $(KDIR) M=$(PWD) modules

check:
	$(MAKE) -C $(KDIR) M=$(PWD) C=2 modules

clean:
	$(MAKE) -C $(KDIR) M=$(PWD) clean
