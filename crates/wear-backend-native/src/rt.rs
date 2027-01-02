//! Functions and variables of the runtime that generated code refers to.
//!
//! They live in `runtime/c/wear_rt.h`, `wear_obj.h` and `kilat.h`. The build script looks the addresses up in the
//! compiled runtime, so a name that does not exist there fails the build. Functions that `extern` declarations of the
//! library name (`wr_os_stat` ...) are not listed here, `Stub::external` finds them by their text.

use crate::mir::Sym;

macro_rules! names {
    ($($name:ident)*) => {
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        #[repr(u16)]
        pub enum Rt { $($name),* }

        pub const NAMES: &[&str] = &[$(stringify!($name)),*];
    };
}

names! {
    // panics, errors
    wr_panic wr_panic_index wr_err wr_ending wr_site wr_site_raise wr_site_of wr_site_at wr_exit
    // memory
    wr_alloc_any wr_free_any wr_alloc_refill wr_free_lists wr_drop_depth wr_drop_len wr_drop_defer wr_drop_drain
    wr_weak_new wr_weak_get wr_weak_clear
    wrk_checked_alloc wrk_checked_free wrk_checked_retain wrk_checked_release
    // texts
    wr_ascii wr_true_lit_s wr_false_lit_s
    wr_str_free wr_str_concat2 wr_concat_parts wr_str_eq wr_str_cmp wr_str_is wr_str_index wr_str_slice wr_str_find
    wr_str_rfind wr_str_replace wr_str_upper wr_str_lower wr_str_strip wr_str_starts_with wr_str_ends_with
    wr_str_repeat wr_str_ord wr_str_chr wr_str_off_next wr_str_off_char wr_str_char_at wr_str_hash
    wr_str_plus_part wr_str_plus wr_str_plus_chr wr_str_plus_char wr_str_restore
    // numbers
    wr_parse_int wr_parse_float wr_fmt_i64 wr_fmt_u64 wr_fmt_f64 wr_fmt_f32 wr_i64_to_str wr_u64_to_str
    wr_f64_to_str wr_f32_to_str wr_f64_to_fixed wr_hash_i64 wr_hash_f64 wr_hash_combine wr_fmod_floor wr_fdiv_floor
    wr_sin wr_cos wr_tan wr_asin wr_acos wr_atan wr_atan2 wr_sinh wr_cosh wr_tanh wr_exp wr_log wr_log2 wr_log10 wr_pow
    // system
    wr_write wr_write_i64 wr_write_u64 wr_write_f64 wr_write_f32 wr_time_now wr_time_mono wr_sleep wr_read_line
    wr_read_file wr_write_file wr_file_exists wr_remove_file wr_make_dir wr_file_error wr_env wr_entropy
    // lists
    wrk_list_new wrk_list_of wrk_list_drop wrk_list_grow wrk_list_reserve wrk_list_insert wrk_list_cut wrk_list_clear
    wrk_list_slice wrk_list_copy wrk_list_concat wrk_list_extend wrk_list_repeat wrk_list_reverse wrk_list_swap
    wrk_split wrk_split_ws wrk_join wrk_list_dir wrk_args wrk_read_bytes wrk_write_bytes
    // dicts and sets
    wrk_table_new wrk_table_drop wrk_table_resize wrk_table_clear wrk_table_copy wrk_table_next wrk_table_at
    wrk_get_i wrk_at_i wrk_put_i wrk_add_i wrk_remove_i
    wrk_get_f wrk_at_f wrk_put_f wrk_add_f wrk_remove_f
    wrk_get_s wrk_at_s wrk_put_s wrk_add_s wrk_remove_s
    wrk_get_u wrk_at_u wrk_put_u wrk_add_u wrk_remove_u
    // function values
    wrk_fn_same wrk_fn_hash wrk_fn_name wrk_fn_is_class wrk_fn_id wrk_fn_of
}

impl Rt {
    pub fn sym(self) -> Sym {
        Sym::Rt(self as u16)
    }
}
