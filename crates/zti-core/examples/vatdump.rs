use zti_core::{Calc, Key};
use zti_core::vars::vat::{self, addr, ram_word};
fn main() {
    let rom = std::fs::read(std::env::args().nth(1).unwrap()).unwrap();
    let mut c = Calc::from_rom(rom).unwrap();
    c.run_ms(1500);
    c.key(Key::On, true); c.run_ms(80); c.key(Key::On, false); c.run_ms(2000);
    println!("editing={} free_ram={:?}", vat::is_editing(&c), vat::free_ram(&c));
    for (n, a) in [("fpBase",0x9822u16),("FPS",addr::FPS),("OPBase",0x9826),("OPS",addr::OPS),("pTempCnt",0x982A),("pTemp",addr::PTEMP),("progPtr",addr::PROG_PTR),("newDataPtr",0x9832),("editTop",addr::EDIT_TOP),("editCursor",addr::EDIT_CURSOR),("editTail",addr::EDIT_TAIL),("editBtm",addr::EDIT_BTM),("editSym",0x9706),("editDat",0x9708),("cxMain",0x858D),("cxPutAway",0x8591),("cxCurApp",0x859A)] {
        println!("{n:10} {:04X}", ram_word(&c, a));
    }
    println!("halted={} iff1={} pc={:04X} sp={:04X}", c.cpu.halted, c.cpu.iff1, c.cpu.pc, c.cpu.sp);
    println!("vars: {:?}", vat::list(&c).map(|l| l.iter().map(|e| format!("{}@{:04X}", e.display_name(), e.address)).collect::<Vec<_>>()));
}
