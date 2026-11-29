
/home/wzy/Venuos/venuos/logs/timer-sstc-20261127/candidate/assets/rv64/starryos:	file format elf64-littleriscv

Disassembly of section .text:

ffffffff80001164 <trap_vector_base>:
ffffffff80001164:      	csrrw	tp, sscratch, tp
ffffffff80001168:      	bnez	tp, 0xffffffff800011d4 <trap_vector_base+0x70>
ffffffff8000116c:      	csrr	tp, sscratch
ffffffff80001170:      	csrw	sscratch, zero
ffffffff80001174:      	sd	t0, 0x10(tp)
ffffffff80001178:      	sd	t1, 0x18(tp)
ffffffff8000117c:      	ld	t0, 0x0(tp)
ffffffff80001180:      	addi	sp, sp, -0x110
ffffffff80001182:      	sd	zero, 0x0(sp)
ffffffff80001184:      	sd	ra, 0x8(sp)
ffffffff80001186:      	sd	gp, 0x18(sp)
ffffffff80001188:      	sd	tp, 0x20(sp)
ffffffff8000118a:      	sd	t0, 0x28(sp)
ffffffff8000118c:      	sd	t1, 0x30(sp)
ffffffff8000118e:      	sd	t2, 0x38(sp)
ffffffff80001190:      	sd	s0, 0x40(sp)
ffffffff80001192:      	sd	s1, 0x48(sp)
ffffffff80001194:      	sd	a0, 0x50(sp)
ffffffff80001196:      	sd	a1, 0x58(sp)
ffffffff80001198:      	sd	a2, 0x60(sp)
ffffffff8000119a:      	sd	a3, 0x68(sp)
ffffffff8000119c:      	sd	a4, 0x70(sp)
ffffffff8000119e:      	sd	a5, 0x78(sp)
ffffffff800011a0:      	sd	a6, 0x80(sp)
ffffffff800011a2:      	sd	a7, 0x88(sp)
ffffffff800011a4:      	sd	s2, 0x90(sp)
ffffffff800011a6:      	sd	s3, 0x98(sp)
ffffffff800011a8:      	sd	s4, 0xa0(sp)
ffffffff800011aa:      	sd	s5, 0xa8(sp)
ffffffff800011ac:      	sd	s6, 0xb0(sp)
ffffffff800011ae:      	sd	s7, 0xb8(sp)
ffffffff800011b0:      	sd	s8, 0xc0(sp)
ffffffff800011b2:      	sd	s9, 0xc8(sp)
ffffffff800011b4:      	sd	s10, 0xd0(sp)
ffffffff800011b6:      	sd	s11, 0xd8(sp)
ffffffff800011b8:      	sd	t3, 0xe0(sp)
ffffffff800011ba:      	sd	t4, 0xe8(sp)
ffffffff800011bc:      	sd	t5, 0xf0(sp)
ffffffff800011be:      	sd	t6, 0xf8(sp)
ffffffff800011c0:      	ld	t1, 0x10(tp)
ffffffff800011c4:      	sd	t1, 0x28(sp)
ffffffff800011c6:      	ld	t1, 0x18(tp)
ffffffff800011ca:      	sd	t1, 0x30(sp)
ffffffff800011cc:      	addi	t1, sp, 0x110
ffffffff800011d0:      	sd	t1, 0x10(sp)
ffffffff800011d2:      	j	0xffffffff8000123c <trap_vector_base+0xd8>
ffffffff800011d4:      	sd	t0, 0x10(tp)
ffffffff800011d8:      	sd	t1, 0x18(tp)
ffffffff800011dc:      	ld	t0, 0x0(tp)
ffffffff800011e0:      	ld	t1, 0x50(t0)
ffffffff800011e4:      	sd	sp, 0x10(t1)
ffffffff800011e8:      	mv	sp, t1
ffffffff800011ea:      	sd	ra, 0x8(sp)
ffffffff800011ec:      	sd	gp, 0x18(sp)
ffffffff800011ee:      	sd	tp, 0x20(sp)
ffffffff800011f0:      	sd	t0, 0x28(sp)
ffffffff800011f2:      	sd	t1, 0x30(sp)
ffffffff800011f4:      	sd	t2, 0x38(sp)
ffffffff800011f6:      	sd	s0, 0x40(sp)
ffffffff800011f8:      	sd	s1, 0x48(sp)
ffffffff800011fa:      	sd	a0, 0x50(sp)
ffffffff800011fc:      	sd	a1, 0x58(sp)
ffffffff800011fe:      	sd	a2, 0x60(sp)
ffffffff80001200:      	sd	a3, 0x68(sp)
ffffffff80001202:      	sd	a4, 0x70(sp)
ffffffff80001204:      	sd	a5, 0x78(sp)
ffffffff80001206:      	sd	a6, 0x80(sp)
ffffffff80001208:      	sd	a7, 0x88(sp)
ffffffff8000120a:      	sd	s2, 0x90(sp)
ffffffff8000120c:      	sd	s3, 0x98(sp)
ffffffff8000120e:      	sd	s4, 0xa0(sp)
ffffffff80001210:      	sd	s5, 0xa8(sp)
ffffffff80001212:      	sd	s6, 0xb0(sp)
ffffffff80001214:      	sd	s7, 0xb8(sp)
ffffffff80001216:      	sd	s8, 0xc0(sp)
ffffffff80001218:      	sd	s9, 0xc8(sp)
ffffffff8000121a:      	sd	s10, 0xd0(sp)
ffffffff8000121c:      	sd	s11, 0xd8(sp)
ffffffff8000121e:      	sd	t3, 0xe0(sp)
ffffffff80001220:      	sd	t4, 0xe8(sp)
ffffffff80001222:      	sd	t5, 0xf0(sp)
ffffffff80001224:      	sd	t6, 0xf8(sp)
ffffffff80001226:      	csrr	t1, sscratch
ffffffff8000122a:      	sd	t1, 0x20(sp)
ffffffff8000122c:      	csrw	sscratch, zero
ffffffff80001230:      	ld	t1, 0x10(tp)
ffffffff80001234:      	sd	t1, 0x28(sp)
ffffffff80001236:      	ld	t1, 0x18(tp)
ffffffff8000123a:      	sd	t1, 0x30(sp)
ffffffff8000123c:      	csrr	t1, sepc
ffffffff80001240:      	csrr	t2, sstatus
ffffffff80001244:      	sd	t1, 0x100(sp)
ffffffff80001246:      	sd	t2, 0x108(sp)
ffffffff80001248:      	csrw	sscratch, zero

ffffffff8000124c <.Lpcrel_hi0>:
ffffffff8000124c:      	auipc	gp, 0xf90
ffffffff80001250:      	addi	gp, gp, -0x48c
ffffffff80001254:      	andi	t2, t2, 0x100
ffffffff80001258:      	beqz	t2, 0xffffffff8000126e <.Lpcrel_hi1+0x10>
ffffffff8000125c:      	mv	a0, sp

ffffffff8000125e <.Lpcrel_hi1>:
ffffffff8000125e:      	auipc	ra, 0xf90
ffffffff80001262:      	ld	ra, 0x6f2(ra)
ffffffff80001266:      	auipc	t1, 0xc0
ffffffff8000126a:      	jr	-0x756(t1) <riscv_trap_handler>
ffffffff8000126e:      	ld	t0, 0x0(tp)
ffffffff80001272:      	ld	sp, 0x48(t0)
ffffffff80001276:      	ld	s0, 0x0(sp)
ffffffff80001278:      	ld	s1, 0x8(sp)
ffffffff8000127a:      	ld	s2, 0x10(sp)
ffffffff8000127c:      	ld	s3, 0x18(sp)
ffffffff8000127e:      	ld	s4, 0x20(sp)
ffffffff80001280:      	ld	s5, 0x28(sp)
ffffffff80001282:      	ld	s6, 0x30(sp)
ffffffff80001284:      	ld	s7, 0x38(sp)
ffffffff80001286:      	ld	s8, 0x40(sp)
ffffffff80001288:      	ld	s9, 0x48(sp)
ffffffff8000128a:      	ld	s10, 0x50(sp)
ffffffff8000128c:      	ld	s11, 0x58(sp)
ffffffff8000128e:      	ld	ra, 0x60(sp)
ffffffff80001290:      	ld	gp, 0x68(sp)
ffffffff80001292:      	ld	tp, 0x70(sp)
ffffffff80001294:      	addi	sp, sp, 0x80
ffffffff80001296:      	ret

ffffffff80001298 <enter_user>:
ffffffff80001298:      	addi	sp, sp, -0x80
ffffffff8000129a:      	sd	s0, 0x0(sp)
ffffffff8000129c:      	sd	s1, 0x8(sp)
ffffffff8000129e:      	sd	s2, 0x10(sp)
ffffffff800012a0:      	sd	s3, 0x18(sp)
ffffffff800012a2:      	sd	s4, 0x20(sp)
ffffffff800012a4:      	sd	s5, 0x28(sp)
ffffffff800012a6:      	sd	s6, 0x30(sp)
ffffffff800012a8:      	sd	s7, 0x38(sp)
ffffffff800012aa:      	sd	s8, 0x40(sp)
ffffffff800012ac:      	sd	s9, 0x48(sp)
ffffffff800012ae:      	sd	s10, 0x50(sp)
ffffffff800012b0:      	sd	s11, 0x58(sp)
ffffffff800012b2:      	sd	ra, 0x60(sp)
ffffffff800012b4:      	sd	gp, 0x68(sp)
ffffffff800012b6:      	sd	tp, 0x70(sp)
ffffffff800012b8:      	ld	t0, 0x0(tp)
ffffffff800012bc:      	sd	sp, 0x48(t0)
ffffffff800012c0:      	sd	a0, 0x50(t0)
ffffffff800012c4:      	mv	sp, a0

ffffffff800012c6 <.Ltrap_return>:
ffffffff800012c6:      	ld	t0, 0x100(sp)
ffffffff800012c8:      	ld	t1, 0x108(sp)
ffffffff800012ca:      	csrw	sepc, t0
ffffffff800012ce:      	csrw	sstatus, t1
ffffffff800012d2:      	andi	t2, t1, 0x100
ffffffff800012d6:      	beqz	t2, 0xffffffff8000131c <.Ltrap_return+0x56>
ffffffff800012da:      	csrw	sscratch, zero
ffffffff800012de:      	ld	ra, 0x8(sp)
ffffffff800012e0:      	ld	gp, 0x18(sp)
ffffffff800012e2:      	ld	tp, 0x20(sp)
ffffffff800012e4:      	ld	t0, 0x28(sp)
ffffffff800012e6:      	ld	t1, 0x30(sp)
ffffffff800012e8:      	ld	t2, 0x38(sp)
ffffffff800012ea:      	ld	s0, 0x40(sp)
ffffffff800012ec:      	ld	s1, 0x48(sp)
ffffffff800012ee:      	ld	a0, 0x50(sp)
ffffffff800012f0:      	ld	a1, 0x58(sp)
ffffffff800012f2:      	ld	a2, 0x60(sp)
ffffffff800012f4:      	ld	a3, 0x68(sp)
ffffffff800012f6:      	ld	a4, 0x70(sp)
ffffffff800012f8:      	ld	a5, 0x78(sp)
ffffffff800012fa:      	ld	a6, 0x80(sp)
ffffffff800012fc:      	ld	a7, 0x88(sp)
ffffffff800012fe:      	ld	s2, 0x90(sp)
ffffffff80001300:      	ld	s3, 0x98(sp)
ffffffff80001302:      	ld	s4, 0xa0(sp)
ffffffff80001304:      	ld	s5, 0xa8(sp)
ffffffff80001306:      	ld	s6, 0xb0(sp)
ffffffff80001308:      	ld	s7, 0xb8(sp)
ffffffff8000130a:      	ld	s8, 0xc0(sp)
ffffffff8000130c:      	ld	s9, 0xc8(sp)
ffffffff8000130e:      	ld	s10, 0xd0(sp)
ffffffff80001310:      	ld	s11, 0xd8(sp)
ffffffff80001312:      	ld	t3, 0xe0(sp)
ffffffff80001314:      	ld	t4, 0xe8(sp)
ffffffff80001316:      	ld	t5, 0xf0(sp)
ffffffff80001318:      	ld	t6, 0xf8(sp)
ffffffff8000131a:      	j	0xffffffff8000135c <.Ltrap_return+0x96>
ffffffff8000131c:      	csrw	sscratch, tp
ffffffff80001320:      	ld	ra, 0x8(sp)
ffffffff80001322:      	ld	gp, 0x18(sp)
ffffffff80001324:      	ld	tp, 0x20(sp)
ffffffff80001326:      	ld	t0, 0x28(sp)
ffffffff80001328:      	ld	t1, 0x30(sp)
ffffffff8000132a:      	ld	t2, 0x38(sp)
ffffffff8000132c:      	ld	s0, 0x40(sp)
ffffffff8000132e:      	ld	s1, 0x48(sp)
ffffffff80001330:      	ld	a0, 0x50(sp)
ffffffff80001332:      	ld	a1, 0x58(sp)
ffffffff80001334:      	ld	a2, 0x60(sp)
ffffffff80001336:      	ld	a3, 0x68(sp)
ffffffff80001338:      	ld	a4, 0x70(sp)
ffffffff8000133a:      	ld	a5, 0x78(sp)
ffffffff8000133c:      	ld	a6, 0x80(sp)
ffffffff8000133e:      	ld	a7, 0x88(sp)
ffffffff80001340:      	ld	s2, 0x90(sp)
ffffffff80001342:      	ld	s3, 0x98(sp)
ffffffff80001344:      	ld	s4, 0xa0(sp)
ffffffff80001346:      	ld	s5, 0xa8(sp)
ffffffff80001348:      	ld	s6, 0xb0(sp)
ffffffff8000134a:      	ld	s7, 0xb8(sp)
ffffffff8000134c:      	ld	s8, 0xc0(sp)
ffffffff8000134e:      	ld	s9, 0xc8(sp)
ffffffff80001350:      	ld	s10, 0xd0(sp)
ffffffff80001352:      	ld	s11, 0xd8(sp)
ffffffff80001354:      	ld	t3, 0xe0(sp)
ffffffff80001356:      	ld	t4, 0xe8(sp)
ffffffff80001358:      	ld	t5, 0xf0(sp)
ffffffff8000135a:      	ld	t6, 0xf8(sp)
ffffffff8000135c:      	ld	sp, 0x10(sp)
ffffffff8000135e:      	sret
ffffffff80001362:      	nop
ffffffff80001364:      	nop
ffffffff80001368:      	nop
ffffffff8000136c:      	nop
ffffffff80001370:      	nop
ffffffff80001374:      	nop
ffffffff80001378:      	nop
ffffffff8000137c:      	nop
ffffffff80001380:      	nop
ffffffff80001384:      	nop
ffffffff80001388:      	nop
ffffffff8000138c:      	nop
ffffffff80001390:      	nop
ffffffff80001394:      	nop
ffffffff80001398:      	nop
ffffffff8000139c:      	nop
ffffffff800013a0:      	nop
ffffffff800013a4:      	nop
ffffffff800013a8:      	nop
ffffffff800013ac:      	nop
ffffffff800013b0:      	nop
ffffffff800013b4:      	nop
ffffffff800013b8:      	nop
ffffffff800013bc:      	nop
ffffffff800013c0:      	nop
ffffffff800013c4:      	nop
ffffffff800013c8:      	nop
ffffffff800013cc:      	nop
ffffffff800013d0:      	nop
ffffffff800013d4:      	nop
ffffffff800013d8:      	nop
ffffffff800013dc:      	nop
ffffffff800013e0:      	nop
ffffffff800013e4:      	nop
ffffffff800013e8:      	nop
ffffffff800013ec:      	nop
ffffffff800013f0:      	nop
ffffffff800013f4:      	nop
ffffffff800013f8:      	nop
ffffffff800013fc:      	nop
ffffffff80001400:      	nop
ffffffff80001404:      	nop
ffffffff80001408:      	nop
ffffffff8000140c:      	nop
ffffffff80001410:      	nop
ffffffff80001414:      	nop
ffffffff80001418:      	nop
ffffffff8000141c:      	nop
ffffffff80001420:      	nop
ffffffff80001424:      	nop
ffffffff80001428:      	nop
ffffffff8000142c:      	nop
ffffffff80001430:      	nop
ffffffff80001434:      	nop
ffffffff80001438:      	nop
ffffffff8000143c:      	nop
ffffffff80001440:      	nop
ffffffff80001444:      	nop
ffffffff80001448:      	nop
ffffffff8000144c:      	nop
ffffffff80001450:      	nop
ffffffff80001454:      	nop
ffffffff80001458:      	nop
ffffffff8000145c:      	nop
ffffffff80001460:      	nop
ffffffff80001464:      	nop
ffffffff80001468:      	nop
ffffffff8000146c:      	nop
ffffffff80001470:      	nop
ffffffff80001474:      	nop
ffffffff80001478:      	nop
ffffffff8000147c:      	nop
ffffffff80001480:      	nop
ffffffff80001484:      	nop
ffffffff80001488:      	nop
ffffffff8000148c:      	nop
ffffffff80001490:      	nop
ffffffff80001494:      	nop
ffffffff80001498:      	nop
ffffffff8000149c:      	nop
ffffffff800014a0:      	nop
ffffffff800014a4:      	nop
ffffffff800014a8:      	nop
ffffffff800014ac:      	nop
ffffffff800014b0:      	nop
ffffffff800014b4:      	nop
ffffffff800014b8:      	nop
ffffffff800014bc:      	nop
ffffffff800014c0:      	nop
ffffffff800014c4:      	nop
ffffffff800014c8:      	nop
ffffffff800014cc:      	nop
ffffffff800014d0:      	nop
ffffffff800014d4:      	nop
ffffffff800014d8:      	nop
ffffffff800014dc:      	nop
ffffffff800014e0:      	nop
ffffffff800014e4:      	nop
ffffffff800014e8:      	nop
ffffffff800014ec:      	nop
