/* HOM3OS — linked where U-Boot's booti places an arm64 Image loaded at
 * kernel_addr_r=0x02080000: ALIGN_UP(0x02080000, 2M) = 0x02200000.
 * _start also self-relocates here if a different bootloader loads us elsewhere. */
ENTRY(_start)
LOAD_ADDR = 0x02200000;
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
  /* The UI's framebuffer: 2 MB aligned (MMU block granularity; mapped Normal
   * non-cacheable), 4 MiB >= 800x1280x4. Inside __image_size so booti
   * reserves it for us; never loaded from the file, never zeroed by _start. */
  . = ALIGN(0x200000);
  __fb_start = .;
  . += 0x400000;
  __fb_end = .;
  /* HDMI's framebuffer: 8 MiB >= 1920x1080x4, directly after (2 MB aligned). */
  __fb2_start = .;
  . += 0x800000;
  __fb2_end = .;
  /* Device DMA window: 2 MiB, mapped Normal non-cacheable like the
   * framebuffers, for descriptors and buffers that controllers read and
   * write (USB now). Never loaded or zeroed; each user zeroes what it takes. */
  __dma_start = .;
  . += 0x200000;
  __dma_end = .;
  /* The programs' region: programs are linked at __user_start (0x03000000 on the
     board), brk heap above them, mmap and the stack at the top. 32 MiB. */
  __user_start = .;
  . += 0x4000000;
  __user_end = .;
  /* HDMI program surface (/dev/hom3/hdmi): two buffers of 8 MiB, enough for
     every mode the HDMI stage picks (each fits 8 MiB), mapped Normal
     non-cacheable like the framebuffers. After the user region so nothing
     before it moves (programs are linked at __user_start). */
  . = ALIGN(0x200000);
  __hdmi_start = .;
  . += 0x1000000;
  __hdmi_end = .;
  __image_size = . - LOAD_ADDR;   /* arm64 Image header: whole footprint incl. fbs + user region */
  /DISCARD/ : { *(.eh_frame*) *(.note*) *(.comment) }
}
