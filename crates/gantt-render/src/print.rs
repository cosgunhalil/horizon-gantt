//! Windows printing through the standard print dialog and GDI.
//!
//! Pages are rendered with the same SVG renderer as the PDF export, rasterized at the
//! printer's resolution (capped at 300 dpi) and sent with `StretchDIBits`.
//! Printing is two steps because the page size depends on the chosen printer:
//! [`choose_printer`] shows the dialog, then lay out pages for [`Printer::page_size_pt`]
//! and call [`Printer::print`].

use windows::Win32::Foundation::{GlobalFree, HGLOBAL};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteDC, GetDeviceCaps, HALFTONE, HDC, HORZRES, LOGPIXELSX,
    LOGPIXELSY, SRCCOPY, SetStretchBltMode, StretchDIBits, VERTRES,
};
use windows::Win32::Storage::Xps::{AbortDoc, DOCINFOW, EndDoc, EndPage, StartDocW, StartPage};
use windows::Win32::UI::Controls::Dialogs::{
    CommDlgExtendedError, PD_NOPAGENUMS, PD_NOSELECTION, PD_RETURNDC, PD_USEDEVMODECOPIESANDCOLLATE, PRINTDLGW,
    PrintDlgW,
};
use windows::core::PCWSTR;

use crate::RenderError;
use crate::output::rasterize;
use crate::scene::Page;

const MAX_DPI: f64 = 300.0;

/// A printer chosen in the print dialog (owns its device context).
pub struct Printer {
    hdc: HDC,
    width_px: i32,
    height_px: i32,
    dpi_x: f64,
    dpi_y: f64,
}

/// Shows the Windows print dialog. Returns `Ok(None)` if the user cancels.
pub fn choose_printer() -> Result<Option<Printer>, RenderError> {
    let mut pd = PRINTDLGW {
        lStructSize: std::mem::size_of::<PRINTDLGW>() as u32,
        Flags: PD_RETURNDC | PD_NOSELECTION | PD_NOPAGENUMS | PD_USEDEVMODECOPIESANDCOLLATE,
        nCopies: 1,
        ..Default::default()
    };
    // SAFETY: `pd` is a properly initialised PRINTDLGW that lives for the call.
    let ok = unsafe { PrintDlgW(&mut pd) }.as_bool();
    // SAFETY: the dialog allocated these handles (or left them null); we own them now.
    unsafe {
        for h in [pd.hDevMode, pd.hDevNames] {
            if h != HGLOBAL::default() {
                let _ = GlobalFree(Some(h));
            }
        }
    }
    if !ok {
        // SAFETY: plain query of the last common-dialog error.
        let err = unsafe { CommDlgExtendedError() };
        return if err.0 == 0 {
            Ok(None)
        } else {
            Err(RenderError::Print(format!("print dialog error {:#x}", err.0)))
        };
    }
    if pd.hDC.is_invalid() {
        return Err(RenderError::Print("the printer returned no device context".into()));
    }
    // SAFETY: `pd.hDC` is a valid printer DC returned by the dialog.
    let caps = |i| unsafe { GetDeviceCaps(Some(pd.hDC), i) };
    Ok(Some(Printer {
        hdc: pd.hDC,
        width_px: caps(HORZRES),
        height_px: caps(VERTRES),
        dpi_x: f64::from(caps(LOGPIXELSX).max(1)),
        dpi_y: f64::from(caps(LOGPIXELSY).max(1)),
    }))
}

impl Printer {
    /// Printable area of one page in points (orientation as chosen in the dialog).
    pub fn page_size_pt(&self) -> (f64, f64) {
        (
            f64::from(self.width_px) / self.dpi_x * 72.0,
            f64::from(self.height_px) / self.dpi_y * 72.0,
        )
    }

    /// Prints the pages (which should be laid out for [`Self::page_size_pt`]).
    pub fn print(self, pages: &[Page], doc_name: &str) -> Result<(), RenderError> {
        let name: Vec<u16> = doc_name.encode_utf16().chain(Some(0)).collect();
        let info = DOCINFOW {
            cbSize: std::mem::size_of::<DOCINFOW>() as i32,
            lpszDocName: PCWSTR(name.as_ptr()),
            ..Default::default()
        };
        // SAFETY: valid DC and DOCINFOW; `name` outlives the call.
        if unsafe { StartDocW(self.hdc, &info) } <= 0 {
            return Err(RenderError::Print("the printer refused the document".into()));
        }
        let result = pages.iter().try_for_each(|p| self.print_page(p));
        // SAFETY: a document was started on this DC above.
        unsafe {
            if result.is_ok() {
                EndDoc(self.hdc);
            } else {
                AbortDoc(self.hdc);
            }
        }
        result
    }

    fn print_page(&self, page: &Page) -> Result<(), RenderError> {
        let scale = self.dpi_x.min(MAX_DPI) / 72.0;
        let pixmap = rasterize(page, scale)?;
        let (w, h) = (pixmap.width() as i32, pixmap.height() as i32);
        // GDI wants BGRA; the page is opaque so premultiplication doesn't matter.
        let mut bgra = pixmap.data().to_vec();
        for px in bgra.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down rows
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // Keep the page's aspect ratio inside the printable area.
        let dest_w = (page.width / 72.0 * self.dpi_x).round() as i32;
        let dest_h = (page.height / 72.0 * self.dpi_y).round() as i32;
        // SAFETY: valid DC; `bgra` holds w*h*4 bytes matching `bmi`.
        unsafe {
            if StartPage(self.hdc) <= 0 {
                return Err(RenderError::Print("cannot start a page".into()));
            }
            SetStretchBltMode(self.hdc, HALFTONE);
            let lines = StretchDIBits(
                self.hdc,
                0,
                0,
                dest_w.min(self.width_px),
                dest_h.min(self.height_px),
                0,
                0,
                w,
                h,
                Some(bgra.as_ptr().cast()),
                &bmi,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            if lines == 0 {
                return Err(RenderError::Print("the printer driver rejected the page image".into()));
            }
            if EndPage(self.hdc) <= 0 {
                return Err(RenderError::Print("cannot finish a page".into()));
            }
        }
        Ok(())
    }
}

impl Drop for Printer {
    fn drop(&mut self) {
        // SAFETY: we own the DC returned by the print dialog.
        unsafe {
            let _ = DeleteDC(self.hdc);
        }
    }
}
