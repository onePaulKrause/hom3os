/* HOM3OS on Rockchip's own boot loader: the FET3588-C module (on Forlinx's
 * OK3588-C), started by `booti` from that loader's prompt.
 * Its log shows the layout below: OP-TEE at 0x08400000
 * (TEEOS 2 MiB + TA 12 MiB + SHM 2 MiB = 16 MiB), and the memory it gives the
 * kernel 0x00200000-0x08400000, 0x09400000-0xF0000000, then above 4 GiB.
 * Linked where link.ld links (0x02200000) and laid out the same up to the user
 * region. That loader keeps the secure world's memory (OP-TEE) at
 * 0x08400000-0x09400000 and gives the kernel the rest, so the image (all that
 * __image_size covers, which booti reserves) must end below 0x08400000: the
 * HDMI program surface (16 MiB) cannot follow the user region here as it does
 * in link.ld. It sits at a fixed 0x0B000000-0x0C000000 instead, in the
 * loader's second memory bank (0x09400000-0xF0000000) and clear of where it
 * keeps the device tree (fdt_addr_r 0x0a100000); kmain checks that the tree it
 * was given is not inside it before the surface is offered.
 * _start also self-relocates here if a loader puts the image elsewhere. */
ENTRY(_start)
LOAD_ADDR = 0x02200000;
SECURE_MEM = 0x08400000;
SECTIONS {
  . = LOAD_ADDR;
  .text : { KEEP(*(.text.boot)) *(.text*) }
  .rodata : { *(.rodata*) }
  .data : { *(.data*) }
  . = ALIGN(16);
  __bss_start = .;
  .bss : { *(.bss*) *(COMMON) }
  . = ALIGN(16);
  __bss_end = .;
  . = ALIGN(16);
  __stack_bottom = .;
  . += 0x40000; /* 256 KiB stack */
  __stack_top = .;
  /* framebuffer for the UI: 2 MB aligned, 4 MiB >= 800x1280x4 (link.ld) */
  . = ALIGN(0x200000);
  __fb_start = .;
  . += 0x400000;
  __fb_end = .;
  /* HDMI framebuffer: 8 MiB >= 1920x1080x4, directly after */
  __fb2_start = .;
  . += 0x800000;
  __fb2_end = .;
  /* device DMA window: 2 MiB */
  __dma_start = .;
  . += 0x200000;
  __dma_end = .;
  /* user region: 64 MiB, as in link.ld */
  __user_start = .;
  . += 0x4000000;
  __user_end = .;
  __image_size = . - LOAD_ADDR;   /* arm64 Image header: whole footprint incl. fbs + user region */
  /* HDMI program surface (/dev/hom3/hdmi): two buffers of 8 MiB, outside the image (above) */
  __hdmi_start = 0x0B000000;
  __hdmi_end = 0x0C000000;
  /DISCARD/ : { *(.eh_frame*) *(.note*) *(.comment) }
}
ASSERT(LOAD_ADDR + __image_size <= SECURE_MEM, "HOM3OS reaches 0x08400000, the boot loader's secure memory: the user region must shrink, or the image move")
ASSERT(__hdmi_start >= 0x09400000 && __hdmi_end <= 0x0A000000 || __hdmi_start >= 0x0A200000, "the HDMI program surface overlaps the boot loader's secure memory or its device tree")
