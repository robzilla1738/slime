export const copy = {
  en: {
    items: ['All categories','Field notebook','Graph pad','Pencil set','Ink bottle','Brush pen','Sketchbook'],
    inventory:'Inventory', item:'Item', bin:'Bin', quantity:'On hand', editing:'Selected item',
    hint:'↑ ↓ to select · Enter to edit', save:'Save', undo:'Undo', redo:'Redo', compare:'Nearby items · units',
    system:'System', light:'Light', dark:'Dark', theme:'Theme', search:'Search item number',
    empty:'No matching items', count:'items', saved:'Saved', undone:'Undone', redone:'Redone',
    invalid:'Enter a whole number from 0 to 9,999.', preferences:'Preferences',
  },
  ar: {
    items:['كل الفئات','دفتر ميداني','دفتر مربعات','مجموعة أقلام','زجاجة حبر','قلم فرشاة','دفتر رسم'],
    inventory:'المخزون', item:'الصنف', bin:'الرف', quantity:'المتوفر', editing:'الصنف المختار',
    hint:'↑ ↓ للاختيار · إدخال للتعديل', save:'حفظ', undo:'تراجع', redo:'إعادة', compare:'وحدات الأصناف المجاورة',
    system:'النظام', light:'فاتح', dark:'داكن', theme:'المظهر', search:'ابحث برقم الصنف',
    empty:'لا توجد نتائج', count:'صنف', saved:'تم الحفظ', undone:'تم التراجع', redone:'تمت الإعادة',
    invalid:'أدخل عدداً صحيحاً من ٠ إلى ٩٩٩٩.', preferences:'التفضيلات',
  }
};

export const digits = value => value.trim()
  .replace(/[٠-٩]/gu, digit => String(digit.charCodeAt(0) - 1632))
  .replace(/[۰-۹]/gu, digit => String(digit.charCodeAt(0) - 1776));
