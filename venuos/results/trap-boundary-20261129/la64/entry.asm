
/home/wzy/Venuos/venuos/logs/mossos-20261123/frozen92-original-la64/assets/la64/starryos:	file format elf64-loongarch

Disassembly of section .text:

ffffffff80011000 <exception_entry_base>:
ffffffff80011000:      	csrwr	$t0, 49
ffffffff80011004:      	csrwr	$t1, 50
ffffffff80011008:      	csrrd	$t1, 1
ffffffff8001100c:      	andi	$t1, $t1, 3
ffffffff80011010:      	move	$t0, $sp
ffffffff80011014:      	bnez	$t1, 20 <exception_entry_base+0x28>
ffffffff80011018:      	csrwr	$t0, 48
ffffffff8001101c:      	addi.d	$sp, $sp, -272
ffffffff80011020:      	st.d	$zero, $sp, 0
ffffffff80011024:      	b	12 <exception_entry_base+0x30>
ffffffff80011028:      	csrrd	$sp, 48
ffffffff8001102c:      	csrwr	$t0, 48
ffffffff80011030:      	csrrd	$t0, 49
ffffffff80011034:      	csrrd	$t1, 50
ffffffff80011038:      	st.d	$ra, $sp, 8
ffffffff8001103c:      	st.d	$tp, $sp, 16
ffffffff80011040:      	st.d	$a0, $sp, 32
ffffffff80011044:      	st.d	$a1, $sp, 40
ffffffff80011048:      	st.d	$a2, $sp, 48
ffffffff8001104c:      	st.d	$a3, $sp, 56
ffffffff80011050:      	st.d	$a4, $sp, 64
ffffffff80011054:      	st.d	$a5, $sp, 72
ffffffff80011058:      	st.d	$a6, $sp, 80
ffffffff8001105c:      	st.d	$a7, $sp, 88
ffffffff80011060:      	st.d	$t0, $sp, 96
ffffffff80011064:      	st.d	$t1, $sp, 104
ffffffff80011068:      	st.d	$t2, $sp, 112
ffffffff8001106c:      	st.d	$t3, $sp, 120
ffffffff80011070:      	st.d	$t4, $sp, 128
ffffffff80011074:      	st.d	$t5, $sp, 136
ffffffff80011078:      	st.d	$t6, $sp, 144
ffffffff8001107c:      	st.d	$t7, $sp, 152
ffffffff80011080:      	st.d	$t8, $sp, 160
ffffffff80011084:      	st.d	$r21, $sp, 168
ffffffff80011088:      	st.d	$fp, $sp, 176
ffffffff8001108c:      	st.d	$s0, $sp, 184
ffffffff80011090:      	st.d	$s1, $sp, 192
ffffffff80011094:      	st.d	$s2, $sp, 200
ffffffff80011098:      	st.d	$s3, $sp, 208
ffffffff8001109c:      	st.d	$s4, $sp, 216
ffffffff800110a0:      	st.d	$s5, $sp, 224
ffffffff800110a4:      	st.d	$s6, $sp, 232
ffffffff800110a8:      	st.d	$s7, $sp, 240
ffffffff800110ac:      	st.d	$s8, $sp, 248
ffffffff800110b0:      	csrrd	$t0, 48
ffffffff800110b4:      	csrwr	$zero, 48
ffffffff800110b8:      	csrrd	$t1, 1
ffffffff800110bc:      	csrrd	$t2, 6
ffffffff800110c0:      	st.d	$t0, $sp, 24
ffffffff800110c4:      	st.d	$t1, $sp, 256
ffffffff800110c8:      	st.d	$t2, $sp, 264
ffffffff800110cc:      	andi	$t2, $t1, 3
ffffffff800110d0:      	beqz	$t2, 8 <exception_entry_base+0xd8>
ffffffff800110d4:      	csrrd	$r21, 51
ffffffff800110d8:      	move	$a0, $sp
ffffffff800110dc:      	bnez	$t2, 16 <exception_entry_base+0xec>
ffffffff800110e0:      	pcalau12i	$ra, 0
ffffffff800110e4:      	addi.d	$ra, $ra, 364
ffffffff800110e8:      	b	593368 <loongarch64_trap_handler>
ffffffff800110ec:      	ld.d	$sp, $a0, 0
ffffffff800110f0:      	st.d	$zero, $a0, 0
ffffffff800110f4:      	ld.d	$ra, $sp, 0
ffffffff800110f8:      	ld.d	$tp, $sp, 8
ffffffff800110fc:      	ld.d	$fp, $sp, 16
ffffffff80011100:      	ld.d	$s0, $sp, 32
ffffffff80011104:      	ld.d	$s1, $sp, 40
ffffffff80011108:      	ld.d	$s2, $sp, 48
ffffffff8001110c:      	ld.d	$s3, $sp, 56
ffffffff80011110:      	ld.d	$s4, $sp, 64
ffffffff80011114:      	ld.d	$s5, $sp, 72
ffffffff80011118:      	ld.d	$s6, $sp, 80
ffffffff8001111c:      	ld.d	$s7, $sp, 88
ffffffff80011120:      	ld.d	$s8, $sp, 96
ffffffff80011124:      	addi.d	$sp, $sp, 112
ffffffff80011128:      	ret

ffffffff8001112c <enter_user>:
ffffffff8001112c:      	addi.d	$sp, $sp, -112
ffffffff80011130:      	st.d	$ra, $sp, 0
ffffffff80011134:      	st.d	$tp, $sp, 8
ffffffff80011138:      	st.d	$fp, $sp, 16
ffffffff8001113c:      	st.d	$s0, $sp, 32
ffffffff80011140:      	st.d	$s1, $sp, 40
ffffffff80011144:      	st.d	$s2, $sp, 48
ffffffff80011148:      	st.d	$s3, $sp, 56
ffffffff8001114c:      	st.d	$s4, $sp, 64
ffffffff80011150:      	st.d	$s5, $sp, 72
ffffffff80011154:      	st.d	$s6, $sp, 80
ffffffff80011158:      	st.d	$s7, $sp, 88
ffffffff8001115c:      	st.d	$s8, $sp, 96
ffffffff80011160:      	st.d	$sp, $a0, 0
ffffffff80011164:      	move	$sp, $a0
ffffffff80011168:      	csrwr	$a0, 48

ffffffff8001116c <.Ltrap_return>:
ffffffff8001116c:      	ld.d	$t0, $sp, 256
ffffffff80011170:      	ld.d	$t1, $sp, 264
ffffffff80011174:      	andi	$t2, $t0, 3
ffffffff80011178:      	csrwr	$t0, 1
ffffffff8001117c:      	csrwr	$t1, 6
ffffffff80011180:      	bnez	$t2, 124 <.Ltrap_return+0x90>
ffffffff80011184:      	ld.d	$ra, $sp, 8
ffffffff80011188:      	ld.d	$tp, $sp, 16
ffffffff8001118c:      	ld.d	$a0, $sp, 32
ffffffff80011190:      	ld.d	$a1, $sp, 40
ffffffff80011194:      	ld.d	$a2, $sp, 48
ffffffff80011198:      	ld.d	$a3, $sp, 56
ffffffff8001119c:      	ld.d	$a4, $sp, 64
ffffffff800111a0:      	ld.d	$a5, $sp, 72
ffffffff800111a4:      	ld.d	$a6, $sp, 80
ffffffff800111a8:      	ld.d	$a7, $sp, 88
ffffffff800111ac:      	ld.d	$t0, $sp, 96
ffffffff800111b0:      	ld.d	$t1, $sp, 104
ffffffff800111b4:      	ld.d	$t2, $sp, 112
ffffffff800111b8:      	ld.d	$t3, $sp, 120
ffffffff800111bc:      	ld.d	$t4, $sp, 128
ffffffff800111c0:      	ld.d	$t5, $sp, 136
ffffffff800111c4:      	ld.d	$t6, $sp, 144
ffffffff800111c8:      	ld.d	$t7, $sp, 152
ffffffff800111cc:      	ld.d	$t8, $sp, 160
ffffffff800111d0:      	ld.d	$fp, $sp, 176
ffffffff800111d4:      	ld.d	$s0, $sp, 184
ffffffff800111d8:      	ld.d	$s1, $sp, 192
ffffffff800111dc:      	ld.d	$s2, $sp, 200
ffffffff800111e0:      	ld.d	$s3, $sp, 208
ffffffff800111e4:      	ld.d	$s4, $sp, 216
ffffffff800111e8:      	ld.d	$s5, $sp, 224
ffffffff800111ec:      	ld.d	$s6, $sp, 232
ffffffff800111f0:      	ld.d	$s7, $sp, 240
ffffffff800111f4:      	ld.d	$s8, $sp, 248
ffffffff800111f8:      	b	124 <.Ltrap_return+0x108>
ffffffff800111fc:      	ld.d	$ra, $sp, 8
ffffffff80011200:      	ld.d	$tp, $sp, 16
ffffffff80011204:      	ld.d	$a0, $sp, 32
ffffffff80011208:      	ld.d	$a1, $sp, 40
ffffffff8001120c:      	ld.d	$a2, $sp, 48
ffffffff80011210:      	ld.d	$a3, $sp, 56
ffffffff80011214:      	ld.d	$a4, $sp, 64
ffffffff80011218:      	ld.d	$a5, $sp, 72
ffffffff8001121c:      	ld.d	$a6, $sp, 80
ffffffff80011220:      	ld.d	$a7, $sp, 88
ffffffff80011224:      	ld.d	$t0, $sp, 96
ffffffff80011228:      	ld.d	$t1, $sp, 104
ffffffff8001122c:      	ld.d	$t2, $sp, 112
ffffffff80011230:      	ld.d	$t3, $sp, 120
ffffffff80011234:      	ld.d	$t4, $sp, 128
ffffffff80011238:      	ld.d	$t5, $sp, 136
ffffffff8001123c:      	ld.d	$t6, $sp, 144
ffffffff80011240:      	ld.d	$t7, $sp, 152
ffffffff80011244:      	ld.d	$t8, $sp, 160
ffffffff80011248:      	ld.d	$r21, $sp, 168
ffffffff8001124c:      	ld.d	$fp, $sp, 176
ffffffff80011250:      	ld.d	$s0, $sp, 184
ffffffff80011254:      	ld.d	$s1, $sp, 192
ffffffff80011258:      	ld.d	$s2, $sp, 200
ffffffff8001125c:      	ld.d	$s3, $sp, 208
ffffffff80011260:      	ld.d	$s4, $sp, 216
ffffffff80011264:      	ld.d	$s5, $sp, 224
ffffffff80011268:      	ld.d	$s6, $sp, 232
ffffffff8001126c:      	ld.d	$s7, $sp, 240
ffffffff80011270:      	ld.d	$s8, $sp, 248
ffffffff80011274:      	ld.d	$sp, $sp, 24
ffffffff80011278:      	ertn
ffffffff8001127c:      	nop
ffffffff80011280:      	nop
ffffffff80011284:      	nop
ffffffff80011288:      	nop
ffffffff8001128c:      	nop
ffffffff80011290:      	nop
ffffffff80011294:      	nop
ffffffff80011298:      	nop
ffffffff8001129c:      	nop
ffffffff800112a0:      	nop
ffffffff800112a4:      	nop
ffffffff800112a8:      	nop
ffffffff800112ac:      	nop
ffffffff800112b0:      	nop
ffffffff800112b4:      	nop
ffffffff800112b8:      	nop
ffffffff800112bc:      	nop
ffffffff800112c0:      	nop
ffffffff800112c4:      	nop
ffffffff800112c8:      	nop
ffffffff800112cc:      	nop
ffffffff800112d0:      	nop
ffffffff800112d4:      	nop
ffffffff800112d8:      	nop
ffffffff800112dc:      	nop
ffffffff800112e0:      	nop
ffffffff800112e4:      	nop
ffffffff800112e8:      	nop
ffffffff800112ec:      	nop
ffffffff800112f0:      	nop
ffffffff800112f4:      	nop
ffffffff800112f8:      	nop
ffffffff800112fc:      	nop
ffffffff80011300:      	nop
ffffffff80011304:      	nop
ffffffff80011308:      	nop
ffffffff8001130c:      	nop
ffffffff80011310:      	nop
ffffffff80011314:      	nop
ffffffff80011318:      	nop
ffffffff8001131c:      	nop
ffffffff80011320:      	nop
ffffffff80011324:      	nop
ffffffff80011328:      	nop
ffffffff8001132c:      	nop
ffffffff80011330:      	nop
ffffffff80011334:      	nop
ffffffff80011338:      	nop
ffffffff8001133c:      	nop
ffffffff80011340:      	nop
ffffffff80011344:      	nop
ffffffff80011348:      	nop
ffffffff8001134c:      	nop
ffffffff80011350:      	nop
ffffffff80011354:      	nop
ffffffff80011358:      	nop
ffffffff8001135c:      	nop
ffffffff80011360:      	nop
ffffffff80011364:      	nop
ffffffff80011368:      	nop
ffffffff8001136c:      	nop
ffffffff80011370:      	nop
ffffffff80011374:      	nop
ffffffff80011378:      	nop
ffffffff8001137c:      	nop
ffffffff80011380:      	nop
