//! The host commands: each one's `Command`, its name in `COMMANDS`, and
//! the argument and OUT counts its forms take, for the error of a call
//! that no form takes.

use sb_core::error::{Error, ErrorKind};

use crate::args::no_form;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Accel,
    Acls,
    Animdef,
    Attr,
    Backcolor,
    Backtrace,
    Beep,
    Beeppan,
    Beeppit,
    Beepstop,
    Beepvol,
    Bgmchk,
    Bgmclear,
    Bgmcont,
    Bgmpause,
    Bgmpitch,
    Bgmplay,
    Bgmset,
    Bgmsetd,
    Bgmstop,
    Bgmvar,
    Bgmvol,
    Bgmwet,
    Brepeat,
    Button,
    Chkchr,
    Chkfile,
    Chkmml,
    Clear,
    Clipboard,
    Cls,
    Color,
    Cont,
    Controller,
    Date,
    Delete,
    Dialog,
    Dtread,
    Efcen,
    Efcset,
    Efcwet,
    Envfocus,
    Envinput,
    Envload,
    Envlocate,
    Envproject,
    Envsave,
    Envstat,
    Envtype,
    Fade,
    Fadechk,
    Files,
    Fontinfo,
    Garray,
    Gbox,
    Gcircle,
    Gclip,
    Gcls,
    Gcolor,
    Gcopy,
    Gfill,
    Gline,
    Gload,
    Gpaint,
    Gpget,
    Gpset,
    Gputchr,
    Gputchrp,
    Gsample,
    Gsave,
    Gtarget,
    Gtri,
    Gupdate,
    Gyroa,
    Gyrosync,
    Gyrov,
    Helpget,
    Helpinfo,
    Inkey,
    Inspect,
    Irread,
    Irsprite,
    Irstart,
    Irstate,
    Irstop,
    Key,
    Keyboard,
    Layer,
    Lclip,
    Lfilter,
    Lmatrix,
    Load,
    Loadg,
    Loadv,
    Locate,
    Maincnt,
    Mbutton,
    Metaedit,
    Metaload,
    Metasave,
    Millisec,
    Perfbegin,
    Perfend,
    Mouse,
    New,
    Pcmcont,
    Pcmpos,
    Pcmstop,
    Pcmstream,
    Pcmvol,
    Prgdel,
    Prgedit,
    Prgget,
    Prgins,
    Prgname,
    Prgseek,
    Prgset,
    Prgsize,
    Project,
    Pushkey,
    Randomize,
    Recchk,
    Recdata,
    Reclen,
    Recpos,
    Recsave,
    Recstart,
    Recstop,
    Rename,
    Result,
    Rnd,
    Rndf,
    Run,
    Save,
    Saveg,
    Savev,
    Scroll,
    Sndmsbal,
    Sndmvol,
    Sndstop,
    Spanim,
    Spchk,
    Spchr,
    Spclr,
    Spcol,
    Spcolor,
    Spcolvec,
    Spdef,
    Spfunc,
    Sphide,
    Sphitinfo,
    Sphitrc,
    Sphitsp,
    Sphome,
    Splayer,
    Splink,
    Spofs,
    Sppage,
    Sprot,
    Spscale,
    Spset,
    Spshow,
    Spstart,
    Spstop,
    Spunlink,
    Spused,
    Spvar,
    Stick,
    Subhide,
    Subrun,
    Subshow,
    Substop,
    Sysparam,
    Talk,
    Talkchk,
    Talkstop,
    Tanim,
    Tarray,
    Tblend,
    Tcbike,
    Tccar,
    Tcfishing,
    Tchk,
    Tchouse,
    Tcolor,
    Tcoord,
    Tcopy,
    Tcpiano,
    Tcplane,
    Tcrobot,
    Tcsubm,
    Tcvehicle,
    Tcvisor,
    Tfill,
    Tfunc,
    Thide,
    Thome,
    Time,
    Tlayer,
    Tload,
    Tmread,
    Tofs,
    Touch,
    Tpage,
    Tput,
    Trace,
    Trot,
    Tsave,
    Tscale,
    Tscreen,
    Tshow,
    Tstart,
    Tstop,
    Tupdate,
    Tvar,
    Vibrate,
    Wavset,
    Wavseta,
    Xctrlstyle,
    Xscreen,
    Xsubscreen,
    Uistate,
}

pub(crate) const COMMANDS: &[(&str, Command)] = &[
    ("ACCEL", Command::Accel),
    ("ACLS", Command::Acls),
    ("ANIMDEF", Command::Animdef),
    ("ATTR", Command::Attr),
    ("BACKCOLOR", Command::Backcolor),
    ("BACKTRACE", Command::Backtrace),
    ("BEEP", Command::Beep),
    ("BEEPPAN", Command::Beeppan),
    ("BEEPPIT", Command::Beeppit),
    ("BEEPSTOP", Command::Beepstop),
    ("BEEPVOL", Command::Beepvol),
    ("BGMCHK", Command::Bgmchk),
    ("BGMCLEAR", Command::Bgmclear),
    ("BGMCONT", Command::Bgmcont),
    ("BGMPAUSE", Command::Bgmpause),
    ("BGMPITCH", Command::Bgmpitch),
    ("BGMPLAY", Command::Bgmplay),
    ("BGMSET", Command::Bgmset),
    ("BGMSETD", Command::Bgmsetd),
    ("BGMSTOP", Command::Bgmstop),
    ("BGMVAR", Command::Bgmvar),
    ("BGMVOL", Command::Bgmvol),
    ("BGMWET", Command::Bgmwet),
    ("BREPEAT", Command::Brepeat),
    ("BUTTON", Command::Button),
    ("CHKCHR", Command::Chkchr),
    ("CHKFILE", Command::Chkfile),
    ("CHKMML", Command::Chkmml),
    ("CLEAR", Command::Clear),
    ("CLIPBOARD", Command::Clipboard),
    ("CLS", Command::Cls),
    ("COLOR", Command::Color),
    ("CONT", Command::Cont),
    ("CONTROLLER", Command::Controller),
    ("DATE$", Command::Date),
    ("DELETE", Command::Delete),
    ("DIALOG", Command::Dialog),
    ("DTREAD", Command::Dtread),
    ("EFCEN", Command::Efcen),
    ("EFCSET", Command::Efcset),
    ("EFCWET", Command::Efcwet),
    ("ENVFOCUS", Command::Envfocus),
    ("ENVINPUT$", Command::Envinput),
    ("ENVLOAD", Command::Envload),
    ("ENVLOCATE", Command::Envlocate),
    ("ENVPROJECT", Command::Envproject),
    ("ENVSAVE", Command::Envsave),
    ("ENVSTAT", Command::Envstat),
    ("ENVTYPE", Command::Envtype),
    ("FADE", Command::Fade),
    ("FADECHK", Command::Fadechk),
    ("FILES", Command::Files),
    ("FONTINFO", Command::Fontinfo),
    ("GARRAY", Command::Garray),
    ("GBOX", Command::Gbox),
    ("GCIRCLE", Command::Gcircle),
    ("GCLIP", Command::Gclip),
    ("GCLS", Command::Gcls),
    ("GCOLOR", Command::Gcolor),
    ("GCOPY", Command::Gcopy),
    ("GFILL", Command::Gfill),
    ("GLINE", Command::Gline),
    ("GLOAD", Command::Gload),
    ("GPAINT", Command::Gpaint),
    ("GPGET", Command::Gpget),
    ("GPSET", Command::Gpset),
    ("GPUTCHR", Command::Gputchr),
    ("GPUTCHRP", Command::Gputchrp),
    ("GSAMPLE", Command::Gsample),
    ("GSAVE", Command::Gsave),
    ("GTARGET", Command::Gtarget),
    ("GTRI", Command::Gtri),
    ("GUPDATE", Command::Gupdate),
    ("GYROA", Command::Gyroa),
    ("GYROSYNC", Command::Gyrosync),
    ("GYROV", Command::Gyrov),
    ("HELPGET", Command::Helpget),
    ("HELPINFO", Command::Helpinfo),
    ("INKEY$", Command::Inkey),
    ("INSPECT", Command::Inspect),
    ("IRREAD", Command::Irread),
    ("IRSPRITE", Command::Irsprite),
    ("IRSTART", Command::Irstart),
    ("IRSTATE", Command::Irstate),
    ("IRSTOP", Command::Irstop),
    ("KEY", Command::Key),
    ("KEYBOARD", Command::Keyboard),
    ("LAYER", Command::Layer),
    ("LCLIP", Command::Lclip),
    ("LFILTER", Command::Lfilter),
    ("LMATRIX", Command::Lmatrix),
    ("LOAD", Command::Load),
    ("LOADG", Command::Loadg),
    ("LOADV", Command::Loadv),
    ("LOCATE", Command::Locate),
    ("MAINCNT", Command::Maincnt),
    ("MBUTTON", Command::Mbutton),
    ("METAEDIT", Command::Metaedit),
    ("METALOAD", Command::Metaload),
    ("METASAVE", Command::Metasave),
    ("MILLISEC", Command::Millisec),
    ("PERFBEGIN", Command::Perfbegin),
    ("PERFEND", Command::Perfend),
    ("MOUSE", Command::Mouse),
    ("NEW", Command::New),
    ("PCMCONT", Command::Pcmcont),
    ("PCMPOS", Command::Pcmpos),
    ("PCMSTOP", Command::Pcmstop),
    ("PCMSTREAM", Command::Pcmstream),
    ("PCMVOL", Command::Pcmvol),
    ("PRGDEL", Command::Prgdel),
    ("PRGEDIT", Command::Prgedit),
    ("PRGGET$", Command::Prgget),
    ("PRGINS", Command::Prgins),
    ("PRGNAME$", Command::Prgname),
    ("PRGSEEK", Command::Prgseek),
    ("PRGSET", Command::Prgset),
    ("PRGSIZE", Command::Prgsize),
    ("PROJECT", Command::Project),
    ("PUSHKEY", Command::Pushkey),
    ("RANDOMIZE", Command::Randomize),
    ("RECCHK", Command::Recchk),
    ("RECDATA", Command::Recdata),
    ("RECLEN", Command::Reclen),
    ("RECPOS", Command::Recpos),
    ("RECSAVE", Command::Recsave),
    ("RECSTART", Command::Recstart),
    ("RECSTOP", Command::Recstop),
    ("RENAME", Command::Rename),
    ("RESULT", Command::Result),
    ("RND", Command::Rnd),
    ("RNDF", Command::Rndf),
    ("RUN", Command::Run),
    ("SAVE", Command::Save),
    ("SAVEG", Command::Saveg),
    ("SAVEV", Command::Savev),
    ("SCROLL", Command::Scroll),
    ("SNDMSBAL", Command::Sndmsbal),
    ("SNDMVOL", Command::Sndmvol),
    ("SNDSTOP", Command::Sndstop),
    ("SPANIM", Command::Spanim),
    ("SPCHK", Command::Spchk),
    ("SPCHR", Command::Spchr),
    ("SPCLR", Command::Spclr),
    ("SPCOL", Command::Spcol),
    ("SPCOLOR", Command::Spcolor),
    ("SPCOLVEC", Command::Spcolvec),
    ("SPDEF", Command::Spdef),
    ("SPFUNC", Command::Spfunc),
    ("SPHIDE", Command::Sphide),
    ("SPHITINFO", Command::Sphitinfo),
    ("SPHITRC", Command::Sphitrc),
    ("SPHITSP", Command::Sphitsp),
    ("SPHOME", Command::Sphome),
    ("SPLAYER", Command::Splayer),
    ("SPLINK", Command::Splink),
    ("SPOFS", Command::Spofs),
    ("SPPAGE", Command::Sppage),
    ("SPROT", Command::Sprot),
    ("SPSCALE", Command::Spscale),
    ("SPSET", Command::Spset),
    ("SPSHOW", Command::Spshow),
    ("SPSTART", Command::Spstart),
    ("SPSTOP", Command::Spstop),
    ("SPUNLINK", Command::Spunlink),
    ("SPUSED", Command::Spused),
    ("SPVAR", Command::Spvar),
    ("STICK", Command::Stick),
    ("SUBHIDE", Command::Subhide),
    ("SUBRUN", Command::Subrun),
    ("SUBSHOW", Command::Subshow),
    ("SUBSTOP", Command::Substop),
    ("SYSPARAM", Command::Sysparam),
    ("TALK", Command::Talk),
    ("TALKCHK", Command::Talkchk),
    ("TALKSTOP", Command::Talkstop),
    ("TANIM", Command::Tanim),
    ("TARRAY", Command::Tarray),
    ("TBLEND", Command::Tblend),
    ("TCBIKE", Command::Tcbike),
    ("TCCAR", Command::Tccar),
    ("TCFISHING", Command::Tcfishing),
    ("TCHK", Command::Tchk),
    ("TCHOUSE", Command::Tchouse),
    ("TCOLOR", Command::Tcolor),
    ("TCOORD", Command::Tcoord),
    ("TCOPY", Command::Tcopy),
    ("TCPIANO", Command::Tcpiano),
    ("TCPLANE", Command::Tcplane),
    ("TCROBOT", Command::Tcrobot),
    ("TCSUBM", Command::Tcsubm),
    ("TCVEHICLE", Command::Tcvehicle),
    ("TCVISOR", Command::Tcvisor),
    ("TFILL", Command::Tfill),
    ("TFUNC", Command::Tfunc),
    ("THIDE", Command::Thide),
    ("THOME", Command::Thome),
    ("TIME$", Command::Time),
    ("TLAYER", Command::Tlayer),
    ("TLOAD", Command::Tload),
    ("TMREAD", Command::Tmread),
    ("TOFS", Command::Tofs),
    ("TOUCH", Command::Touch),
    ("TPAGE", Command::Tpage),
    ("TPUT", Command::Tput),
    ("TRACE", Command::Trace),
    ("TROT", Command::Trot),
    ("TSAVE", Command::Tsave),
    ("TSCALE", Command::Tscale),
    ("TSCREEN", Command::Tscreen),
    ("TSHOW", Command::Tshow),
    ("TSTART", Command::Tstart),
    ("TSTOP", Command::Tstop),
    ("TUPDATE", Command::Tupdate),
    ("TVAR", Command::Tvar),
    ("VIBRATE", Command::Vibrate),
    ("WAVSET", Command::Wavset),
    ("WAVSETA", Command::Wavseta),
    ("XCTRLSTYLE", Command::Xctrlstyle),
    ("XSCREEN", Command::Xscreen),
    ("XSUBSCREEN", Command::Xsubscreen),
    ("UISTATE", Command::Uistate),
];

/// SmileBASIC 4's error for a call that no form takes: `Wrong number of
/// OUT arguments` (53) when its argument count is one of `args` and its OUT
/// count is none of `outs`, `Wrong number of arguments` (52) otherwise.
/// Each command's handler checks the two counts itself, in its own order.
/// Most check the OUT count first ([`Counts::outs`]), some the argument
/// count ([`Counts::args`]), and some sprite commands check for a sprite
/// before the OUT count. Bit n of a mask stands for n, bit 31 for 31 and
/// more.
#[derive(Clone, Copy)]
struct Counts {
    args: u32,
    outs: u32,
}

const fn mask(counts: &[u8]) -> u32 {
    let mut m = 0;
    let mut i = 0;
    while i < counts.len() {
        m |= 1 << counts[i];
        i += 1;
    }
    m
}

const fn at_least(n: u8) -> u32 {
    u32::MAX << n
}

impl Counts {
    /// Never 53.
    const NONE: Counts = Counts { args: 0, outs: 0 };

    /// The OUT count is checked first: any count but `outs` is 53.
    const fn outs(outs: &[u8]) -> Counts {
        Counts::new(u32::MAX, outs)
    }

    /// The argument count is checked first: with one of `args`, a wrong OUT
    /// count is 53.
    const fn args(args: &[u8]) -> Counts {
        Counts::new(mask(args), &[])
    }

    const fn new(args: u32, outs: &[u8]) -> Counts {
        Counts {
            args,
            outs: mask(outs),
        }
    }

    fn out_error(self, args: usize, outs: usize) -> bool {
        let bit = |n: usize| 1u32 << n.min(31);
        self.args & bit(args) != 0 && self.outs & bit(outs) == 0
    }
}

/// The counts SmileBASIC 4's handler for `command` checks (4.4.8).
fn counts(command: Command) -> Counts {
    match command {
        Command::Prgedit => Counts::outs(&[0, 1, 2]),
        Command::Envstat => Counts::outs(&[0, 1, 3, 6]),
        Command::Attr => Counts::outs(&[0, 1, 3]),
        Command::Backcolor
        | Command::Beep
        | Command::Bgmvar
        | Command::Clipboard
        | Command::Color
        | Command::Dialog
        | Command::Envfocus
        | Command::Fade
        | Command::Gcolor
        | Command::Gputchrp
        | Command::Gsample
        | Command::Gtarget
        | Command::Key
        | Command::Lfilter
        | Command::Metaedit
        | Command::Pcmpos
        | Command::Project
        | Command::Sndmvol
        | Command::Sphide
        | Command::Splayer
        | Command::Splink
        | Command::Sppage
        | Command::Spset
        | Command::Spshow
        | Command::Spvar
        | Command::Tblend
        | Command::Tcolor
        | Command::Thide
        | Command::Tlayer
        | Command::Trot
        | Command::Tshow
        | Command::Tvar
        | Command::Vibrate
        | Command::Uistate => Counts::outs(&[0, 1]),
        Command::Xscreen => Counts::outs(&[0, 2, 3, 4, 5]),
        Command::Tofs => Counts::outs(&[0, 2, 3]),
        Command::Brepeat
        | Command::Loadg
        | Command::Locate
        | Command::Thome
        | Command::Tscale
        | Command::Xctrlstyle => Counts::outs(&[0, 2]),
        Command::Tpage => Counts::outs(&[0, 3]),
        Command::Gclip | Command::Lclip | Command::Tscreen | Command::Xsubscreen => {
            Counts::outs(&[0, 4])
        }
        Command::Acls
        | Command::Animdef
        | Command::Beeppan
        | Command::Beeppit
        | Command::Beepstop
        | Command::Beepvol
        | Command::Bgmclear
        | Command::Bgmcont
        | Command::Bgmpause
        | Command::Bgmpitch
        | Command::Bgmplay
        | Command::Bgmset
        | Command::Bgmsetd
        | Command::Bgmstop
        | Command::Bgmvol
        | Command::Bgmwet
        | Command::Cls
        | Command::Efcset
        | Command::Efcwet
        | Command::Envload
        | Command::Envsave
        | Command::Gbox
        | Command::Gcircle
        | Command::Gcls
        | Command::Gcopy
        | Command::Gfill
        | Command::Gline
        | Command::Gload
        | Command::Gpaint
        | Command::Gpset
        | Command::Gputchr
        | Command::Gsave
        | Command::Gtri
        | Command::Gupdate
        | Command::Gyrosync
        | Command::Inspect
        | Command::Irsprite
        | Command::Irstart
        | Command::Irstop
        | Command::Layer
        | Command::Lmatrix
        | Command::Load
        | Command::Metaload
        | Command::Perfbegin
        | Command::Pcmcont
        | Command::Pcmstop
        | Command::Pcmstream
        | Command::Pcmvol
        | Command::Prgdel
        | Command::Prgins
        | Command::Recsave
        | Command::Recstart
        | Command::Recstop
        | Command::Save
        | Command::Saveg
        | Command::Savev
        | Command::Scroll
        | Command::Spanim
        | Command::Spclr
        | Command::Spfunc
        | Command::Spstart
        | Command::Spstop
        | Command::Talk
        | Command::Talkstop
        | Command::Tanim
        | Command::Tcopy
        | Command::Tfill
        | Command::Tfunc
        | Command::Tload
        | Command::Tput
        | Command::Tsave
        | Command::Tstart
        | Command::Tstop
        | Command::Tupdate
        | Command::Wavset
        | Command::Wavseta => Counts::outs(&[0]),
        Command::Chkchr => Counts::outs(&[1, 2]),
        Command::Bgmchk
        | Command::Button
        | Command::Chkmml
        | Command::Envinput
        | Command::Inkey
        | Command::Irstate
        | Command::Mbutton
        | Command::Prgget
        | Command::Prgname
        | Command::Prgsize
        | Command::Recchk
        | Command::Reclen
        | Command::Recpos
        | Command::Rnd
        | Command::Sphitrc
        | Command::Sphitsp
        | Command::Talkchk
        | Command::Tarray => Counts::outs(&[1]),
        Command::Recdata | Command::Stick | Command::Tcoord => Counts::outs(&[2]),
        Command::Accel | Command::Gyroa | Command::Gyrov => Counts::outs(&[3]),
        Command::Irread => Counts::outs(&[4]),
        // Two arguments give the same error as a wrong OUT count.
        Command::Rndf => Counts::outs(&[]),
        Command::Files | Command::Sndmsbal | Command::Touch => Counts::args(&[0, 1, 2]),
        Command::Mouse => Counts::new(mask(&[0, 1]), &[0]),
        Command::Dtread
        | Command::Efcen
        | Command::Helpinfo
        | Command::Prgseek
        | Command::Tmread => Counts::args(&[0, 1]),
        Command::Date
        | Command::Envlocate
        | Command::Envproject
        | Command::Envtype
        | Command::Fadechk
        | Command::Maincnt
        | Command::Metasave
        | Command::Millisec
        | Command::Result
        | Command::Sndstop
        | Command::Sphitinfo
        | Command::Time => Counts::args(&[0]),
        Command::Spofs => Counts::new(mask(&[1, 2]), &[0]),
        Command::Keyboard | Command::Randomize => Counts::args(&[1, 2]),
        Command::Spcolvec => Counts::args(&[1, 3]),
        Command::Spchr | Command::Spdef => Counts::new(mask(&[1]), &[0]),
        Command::Chkfile
        | Command::Controller
        | Command::Delete
        | Command::Garray
        | Command::Perfend
        | Command::Prgset
        | Command::Pushkey
        | Command::Spchk
        | Command::Spunlink
        | Command::Spused
        | Command::Tcbike
        | Command::Tccar
        | Command::Tcfishing
        | Command::Tchk
        | Command::Tchouse
        | Command::Tcpiano
        | Command::Tcplane
        | Command::Tcrobot
        | Command::Tcsubm
        | Command::Tcvehicle
        | Command::Tcvisor => Counts::args(&[1]),
        Command::Fontinfo | Command::Gpget | Command::Helpget | Command::Rename => {
            Counts::args(&[2])
        }
        Command::Spcolor | Command::Sprot => Counts::new(at_least(1), &[0, 1]),
        Command::Sphome | Command::Spscale => Counts::new(at_least(1), &[0, 2]),
        Command::Spcol | Command::Sysparam => Counts::new(at_least(1), &[0]),
        // LOADV checks the counts after the file name, by the file's type.
        _ => Counts::NONE,
    }
}

/// The error for a call of `command` with `args` arguments and `outs` OUT
/// variables that no form takes.
#[cold]
pub(super) fn no_form_error(command: Command, args: usize, outs: usize) -> Error {
    if counts(command).out_error(args, outs) {
        ErrorKind::WrongNumberOfOutArguments.into()
    } else {
        no_form()
    }
}
